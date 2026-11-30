// Package syncapi implements the FastCQ Index Sync HTTP API client.
package syncapi

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"
	"time"
)

const (
	protocolVersion = "1"
	maxObjectBytes  = 64 << 20
)

// Config configures an authenticated client for one FastCQ Index Sync server.
type Config struct {
	BaseURL    string
	Repository string
	Token      string
	HTTPClient *http.Client
}

// Client provides resumable object transfer and manifest publication.
type Client struct {
	base       *url.URL
	repository string
	token      string
	http       *http.Client
}

// Manifest describes immutable objects and Git refs known to FastCQ.
type Manifest struct {
	ProtocolVersion uint32            `json:"protocol_version"`
	RepositoryID    string            `json:"repository_id"`
	FormatID        string            `json:"format_id"`
	Refs            map[string]string `json:"refs"`
	Objects         []string          `json:"objects"`
}

// PushRequest starts or resumes a push. ExpectedRefs is a compare-and-swap
// precondition: a null value means the ref must not exist on the server.
type PushRequest struct {
	OperationID  string             `json:"operation_id"`
	Manifest     Manifest           `json:"manifest"`
	ExpectedRefs map[string]*string `json:"expected_refs"`
}

// PushPlan lists the objects the client must upload before completing a push.
type PushPlan struct {
	OperationID   string   `json:"operation_id"`
	UploadObjects []string `json:"upload_objects"`
}

// PushResult confirms atomic publication of the manifest and refs.
type PushResult struct {
	OperationID  string `json:"operation_id"`
	ManifestETag string `json:"manifest_etag"`
	RefCount     int    `json:"ref_count"`
}

// APIError is a structured error returned by the server.
type APIError struct {
	Status    int    `json:"-"`
	Code      string `json:"code"`
	Message   string `json:"message"`
	Retryable bool   `json:"retryable"`
}

func (e *APIError) Error() string {
	return fmt.Sprintf("FastCQ sync API (%d, %s): %s", e.Status, e.Code, e.Message)
}

// NewClient validates configuration and creates a client with bounded timeouts.
func NewClient(config Config) (*Client, error) {
	base, err := url.Parse(strings.TrimRight(config.BaseURL, "/"))
	if err != nil || base == nil || base.Host == "" || base.RawQuery != "" || base.Fragment != "" {
		return nil, errors.New("sync API base URL must be an absolute URL without query or fragment")
	}
	if base.Scheme != "https" && !(base.Scheme == "http" && isLoopbackHost(base.Hostname())) {
		return nil, errors.New("sync API requires HTTPS; plain HTTP is allowed only for loopback development")
	}
	if config.Repository == "" || strings.ContainsAny(config.Repository, "/\\\x00") {
		return nil, errors.New("repository ID must be a non-empty path segment")
	}
	if config.Token == "" {
		return nil, errors.New("sync API bearer token is required")
	}
	httpClient := config.HTTPClient
	if httpClient == nil {
		httpClient = &http.Client{Timeout: 2 * time.Minute}
	}
	if !validPathID(config.Repository) {
		return nil, errors.New("repository ID may contain only letters, digits, dot, underscore, and hyphen")
	}
	return &Client{base: base, repository: config.Repository, token: config.Token, http: httpClient}, nil
}

// GetManifest fetches the latest fully published manifest.
func (c *Client) GetManifest(ctx context.Context) (Manifest, string, error) {
	var manifest Manifest
	response, err := c.do(ctx, http.MethodGet, c.repoPath("manifest"), nil, "application/json")
	if err != nil {
		return manifest, "", err
	}
	defer response.Body.Close()
	if err := decodeJSON(response.Body, &manifest); err != nil {
		return Manifest{}, "", err
	}
	return manifest, response.Header.Get("ETag"), nil
}

// BeginPush asks the server which content-addressed objects are not present.
// Repeating the same operation ID and request resumes the existing operation.
func (c *Client) BeginPush(ctx context.Context, request PushRequest) (PushPlan, error) {
	var plan PushPlan
	body, err := json.Marshal(request)
	if err != nil {
		return plan, fmt.Errorf("encode push request: %w", err)
	}
	response, err := c.do(ctx, http.MethodPost, c.repoPath("pushes"), bytes.NewReader(body), "application/json")
	if err != nil {
		return plan, err
	}
	defer response.Body.Close()
	if err := decodeJSON(response.Body, &plan); err != nil {
		return PushPlan{}, err
	}
	return plan, nil
}

// PutObject uploads one raw immutable payload. The server verifies its ID from
// the format ID and payload before accepting it.
func (c *Client) PutObject(ctx context.Context, operationID, objectID, formatID string, payload []byte) error {
	if len(payload) > maxObjectBytes {
		return fmt.Errorf("object payload exceeds %d bytes", maxObjectBytes)
	}
	if err := validateID(operationID); err != nil {
		return fmt.Errorf("operation ID: %w", err)
	}
	if err := validateID(objectID); err != nil {
		return fmt.Errorf("object ID: %w", err)
	}
	if formatID == "" || strings.ContainsRune(formatID, '\x00') {
		return errors.New("format ID must be non-empty and contain no NUL bytes")
	}
	path := c.repoPath("pushes", operationID, "objects", objectID)
	response, err := c.doWithHeader(ctx, http.MethodPut, path, bytes.NewReader(payload), "application/octet-stream", "X-FastCQ-Format", formatID)
	if err != nil {
		return err
	}
	response.Body.Close()
	return nil
}

// CompletePush atomically publishes a push after every requested object is
// present and verified. Repeating it for a completed operation is idempotent.
func (c *Client) CompletePush(ctx context.Context, operationID string) (PushResult, error) {
	var result PushResult
	if err := validateID(operationID); err != nil {
		return result, fmt.Errorf("operation ID: %w", err)
	}
	response, err := c.do(ctx, http.MethodPost, c.repoPath("pushes", operationID, "complete"), bytes.NewReader([]byte("{}")), "application/json")
	if err != nil {
		return result, err
	}
	defer response.Body.Close()
	if err := decodeJSON(response.Body, &result); err != nil {
		return PushResult{}, err
	}
	return result, nil
}

// GetObject downloads and verifies the server-provided format metadata. The
// caller remains responsible for recomputing the content-addressed object ID.
func (c *Client) GetObject(ctx context.Context, objectID string) (formatID string, payload []byte, err error) {
	if err := validateID(objectID); err != nil {
		return "", nil, err
	}
	response, err := c.do(ctx, http.MethodGet, c.repoPath("objects", objectID), nil, "application/octet-stream")
	if err != nil {
		return "", nil, err
	}
	defer response.Body.Close()
	if response.ContentLength > maxObjectBytes {
		return "", nil, fmt.Errorf("remote object exceeds %d bytes", maxObjectBytes)
	}
	payload, err = io.ReadAll(io.LimitReader(response.Body, maxObjectBytes+1))
	if err != nil {
		return "", nil, fmt.Errorf("read remote object: %w", err)
	}
	if len(payload) > maxObjectBytes {
		return "", nil, fmt.Errorf("remote object exceeds %d bytes", maxObjectBytes)
	}
	formatID = response.Header.Get("X-FastCQ-Format")
	if formatID == "" {
		return "", nil, errors.New("sync API response is missing X-FastCQ-Format")
	}
	return formatID, payload, nil
}

func (c *Client) do(ctx context.Context, method, path string, body io.Reader, contentType string) (*http.Response, error) {
	return c.doWithHeader(ctx, method, path, body, contentType, "", "")
}

func (c *Client) doWithHeader(ctx context.Context, method, path string, body io.Reader, contentType, header, value string) (*http.Response, error) {
	endpoint := *c.base
	endpoint.Path = strings.TrimRight(endpoint.Path, "/") + "/v1/repositories/" + c.repository + "/" + path
	endpoint.RawPath = ""
	request, err := http.NewRequestWithContext(ctx, method, endpoint.String(), body)
	if err != nil {
		return nil, fmt.Errorf("build sync API request: %w", err)
	}
	request.Header.Set("Authorization", "Bearer "+c.token)
	request.Header.Set("FastCQ-Protocol-Version", protocolVersion)
	request.Header.Set("Accept", "application/json")
	if contentType != "" {
		request.Header.Set("Content-Type", contentType)
	}
	if header != "" {
		request.Header.Set(header, value)
	}
	response, err := c.http.Do(request)
	if err != nil {
		return nil, fmt.Errorf("call FastCQ sync API: %w", err)
	}
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		defer response.Body.Close()
		var apiErr APIError
		if decodeErr := decodeJSON(io.LimitReader(response.Body, 1<<20), &apiErr); decodeErr != nil {
			return nil, fmt.Errorf("FastCQ sync API returned HTTP %d", response.StatusCode)
		}
		apiErr.Status = response.StatusCode
		return nil, &apiErr
	}
	return response, nil
}

func (c *Client) repoPath(parts ...string) string {
	escaped := make([]string, len(parts))
	for i, part := range parts {
		escaped[i] = url.PathEscape(part)
	}
	return strings.Join(escaped, "/")
}

func decodeJSON(reader io.Reader, output any) error {
	decoder := json.NewDecoder(io.LimitReader(reader, 4<<20))
	if err := decoder.Decode(output); err != nil {
		return fmt.Errorf("decode sync API response: %w", err)
	}
	return nil
}

func validateID(id string) error {
	if !validPathID(id) {
		return errors.New("must contain only letters, digits, dot, underscore, and hyphen")
	}
	return nil
}

func validPathID(value string) bool {
	if value == "" || value == "." || value == ".." {
		return false
	}
	for _, char := range value {
		if !(char >= 'a' && char <= 'z' || char >= 'A' && char <= 'Z' || char >= '0' && char <= '9' || char == '.' || char == '_' || char == '-') {
			return false
		}
	}
	return true
}

func isLoopbackHost(host string) bool {
	return host == "localhost" || host == "127.0.0.1" || host == "::1" || strings.HasPrefix(host, "127.")
}
