//go:build cgo && (linux || darwin) && (amd64 || arm64)

// Package fastcq exposes the FastCQ Rust library to Go applications.
package fastcq

/*
#cgo linux,amd64 LDFLAGS: -L${SRCDIR}/lib/linux_amd64 -lfastcq -Wl,-rpath,$ORIGIN
#cgo linux,arm64 LDFLAGS: -L${SRCDIR}/lib/linux_arm64 -lfastcq -Wl,-rpath,$ORIGIN
#cgo darwin,amd64 LDFLAGS: -L${SRCDIR}/lib/darwin_amd64 -lfastcq -Wl,-rpath,@loader_path
#cgo darwin,arm64 LDFLAGS: -L${SRCDIR}/lib/darwin_arm64 -lfastcq -Wl,-rpath,@loader_path
#include <stdlib.h>
#include "fastcq.h"
*/
import "C"

import (
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"unsafe"
)

// Config selects the per-repository database and the Maat-owned index root.
type Config struct {
	DatabasePath     string
	IndexStorageRoot string
}

// Client owns one native FastCQ handle and every watcher started through it.
type Client struct {
	mu       sync.Mutex
	handle   *C.FastCqFfiHandle
	watchers map[uint64]struct{}
	closed   bool
}

type envelope struct {
	OK     bool            `json:"ok"`
	Result json.RawMessage `json:"result"`
	Error  string          `json:"error"`
}

// IndexingSummary describes a successfully published worktree generation.
type IndexingSummary struct {
	Generation    uint64 `json:"generation"`
	Revision      string `json:"revision"`
	FilesRead     uint64 `json:"files_read"`
	FilesParsed   uint64 `json:"files_parsed"`
	FilesReused   uint64 `json:"files_reused"`
	BytesRead     uint64 `json:"bytes_read"`
	ElapsedMicros uint64 `json:"elapsed_micros"`
}

// HistoricalIndexingSummary describes indexing of commits reachable from local refs.
type HistoricalIndexingSummary struct {
	ReachableCommits  uint64 `json:"reachable_commits"`
	FileStates        uint64 `json:"file_states"`
	ParsedBlobs       uint64 `json:"parsed_blobs"`
	ReusedBlobStates  uint64 `json:"reused_blob_states"`
	ExcludedFiles     uint64 `json:"excluded_files"`
	SourceBytes       uint64 `json:"source_bytes"`
	SymbolProjections uint64 `json:"symbol_projections"`
	ElapsedMicros     uint64 `json:"elapsed_micros"`
}

// SymbolOccurrence is one exact syntactic identifier match.
type SymbolOccurrence struct {
	Generation  uint64 `json:"generation"`
	Revision    string `json:"revision"`
	Path        string `json:"path"`
	NodeOrdinal uint64 `json:"node_ordinal"`
	NodeType    string `json:"node_type"`
	Resolution  string `json:"resolution"`
}

// SymbolSearch contains matches from the currently published snapshot.
type SymbolSearch struct {
	Query      string             `json:"query"`
	Generation uint64             `json:"generation"`
	Revision   string             `json:"revision"`
	Matches    []SymbolOccurrence `json:"matches"`
	Truncated  bool               `json:"truncated"`
	Resolution string             `json:"resolution"`
}

// AstNode is a normalized syntax node returned by FastCQ.
type AstNode struct {
	NodeType string    `json:"node_type"`
	Field    *string   `json:"field"`
	Value    string    `json:"value"`
	Children []AstNode `json:"children"`
}

// AstDocument pins an AST response to a published generation.
type AstDocument struct {
	Generation     uint64  `json:"generation"`
	StructuralHash string  `json:"structural_hash"`
	SourceBytes    uint64  `json:"source_bytes"`
	NodeCount      uint64  `json:"node_count"`
	AST            AstNode `json:"ast"`
	Truncated      bool    `json:"truncated"`
}

// Open creates a FastCQ handle. The caller supplies the storage root and the
// remote-derived database path independently; FastCQ ignores watcher events
// beneath the storage root.
func Open(config Config) (*Client, error) {
	if config.DatabasePath == "" || config.IndexStorageRoot == "" {
		return nil, errors.New("database path and index storage root are required")
	}
	if strings.ContainsRune(config.DatabasePath, '\x00') || strings.ContainsRune(config.IndexStorageRoot, '\x00') {
		return nil, errors.New("paths must not contain NUL bytes")
	}
	databasePath := C.CString(config.DatabasePath)
	defer C.free(unsafe.Pointer(databasePath))
	indexStorageRoot := C.CString(config.IndexStorageRoot)
	defer C.free(unsafe.Pointer(indexStorageRoot))

	var nativeError *C.char
	handle := C.fastcq_open(databasePath, indexStorageRoot, &nativeError)
	if handle == nil {
		return nil, fmt.Errorf("open FastCQ: %s", takeString(nativeError))
	}
	return &Client{handle: handle, watchers: make(map[uint64]struct{})}, nil
}

// Close stops all watchers before releasing the native runtime and database.
// It is safe to call Close more than once.
func (c *Client) Close() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return nil
	}
	var stopErrors []error
	for id := range c.watchers {
		if err := c.stopWatcherLocked(id); err != nil {
			stopErrors = append(stopErrors, err)
		}
	}
	C.fastcq_close(c.handle)
	c.handle = nil
	c.closed = true
	return errors.Join(stopErrors...)
}

// IndexWorktree indexes and publishes the repository's current files.
func (c *Client) IndexWorktree(repositoryRoot, revision string) (IndexingSummary, error) {
	var result IndexingSummary
	if strings.ContainsRune(repositoryRoot, '\x00') || strings.ContainsRune(revision, '\x00') {
		return result, errors.New("repository path and revision must not contain NUL bytes")
	}
	err := c.call(func(handle *C.FastCqFfiHandle) *C.char {
		root := C.CString(repositoryRoot)
		defer C.free(unsafe.Pointer(root))
		rev := C.CString(revision)
		defer C.free(unsafe.Pointer(rev))
		return C.fastcq_index_worktree(handle, root, rev)
	}, &result)
	return result, err
}

// IndexGitHistory indexes commits reachable from the repository's local refs.
// Previously indexed commit/blob data is reused by FastCQ.
func (c *Client) IndexGitHistory(repositoryRoot string) (HistoricalIndexingSummary, error) {
	var result HistoricalIndexingSummary
	if strings.ContainsRune(repositoryRoot, '\x00') {
		return result, errors.New("repository path must not contain NUL bytes")
	}
	err := c.call(func(handle *C.FastCqFfiHandle) *C.char {
		root := C.CString(repositoryRoot)
		defer C.free(unsafe.Pointer(root))
		return C.fastcq_index_git_history(handle, root)
	}, &result)
	return result, err
}

// WatchWorktree starts a filesystem watcher owned by this client.
func (c *Client) WatchWorktree(repositoryRoot string) (*Watcher, error) {
	var result struct {
		WatcherID uint64 `json:"watcher_id"`
	}
	if strings.ContainsRune(repositoryRoot, '\x00') {
		return nil, errors.New("repository path must not contain NUL bytes")
	}
	err := c.call(func(handle *C.FastCqFfiHandle) *C.char {
		root := C.CString(repositoryRoot)
		defer C.free(unsafe.Pointer(root))
		return C.fastcq_watch_start(handle, root)
	}, &result)
	if err != nil {
		return nil, err
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return nil, errors.New("FastCQ client is closed")
	}
	c.watchers[result.WatcherID] = struct{}{}
	return &Watcher{client: c, id: result.WatcherID}, nil
}

// FindSymbol searches exact identifier leaves in the current snapshot.
func (c *Client) FindSymbol(name string, limit uint64) (*SymbolSearch, error) {
	var result *SymbolSearch
	if strings.ContainsRune(name, '\x00') {
		return nil, errors.New("symbol name must not contain NUL bytes")
	}
	err := c.call(func(handle *C.FastCqFfiHandle) *C.char {
		query := C.CString(name)
		defer C.free(unsafe.Pointer(query))
		return C.fastcq_find_symbol(handle, query, C.uint64_t(limit))
	}, &result)
	return result, err
}

// GetCurrentAST returns a bounded AST for a repository-relative path.
func (c *Client) GetCurrentAST(path string, maxNodes uint64) (*AstDocument, error) {
	var result *AstDocument
	if strings.ContainsRune(path, '\x00') {
		return nil, errors.New("path must not contain NUL bytes")
	}
	err := c.call(func(handle *C.FastCqFfiHandle) *C.char {
		filePath := C.CString(path)
		defer C.free(unsafe.Pointer(filePath))
		return C.fastcq_get_current_ast(handle, filePath, C.uint64_t(maxNodes))
	}, &result)
	return result, err
}

// Watcher is a session-scoped filesystem watcher.
type Watcher struct {
	client *Client
	id     uint64
	once   sync.Once
	err    error
}

// Stop stops the watcher; repeated calls are safe.
func (w *Watcher) Stop() error {
	w.once.Do(func() { w.err = w.client.stopWatcher(w.id) })
	return w.err
}

func (c *Client) stopWatcher(id uint64) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return nil
	}
	return c.stopWatcherLocked(id)
}

func (c *Client) stopWatcherLocked(id uint64) error {
	if _, active := c.watchers[id]; !active {
		return nil
	}
	var result struct {
		Stopped   bool   `json:"stopped"`
		WatcherID uint64 `json:"watcher_id"`
	}
	err := c.callLocked(func(handle *C.FastCqFfiHandle) *C.char {
		return C.fastcq_watch_stop(handle, C.uint64_t(id))
	}, &result)
	delete(c.watchers, id)
	return err
}

func (c *Client) call(native func(*C.FastCqFfiHandle) *C.char, result any) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.callLocked(native, result)
}

func (c *Client) callLocked(native func(*C.FastCqFfiHandle) *C.char, result any) error {
	if c.closed || c.handle == nil {
		return errors.New("FastCQ client is closed")
	}
	raw := takeString(native(c.handle))
	var reply envelope
	if err := json.Unmarshal([]byte(raw), &reply); err != nil {
		return fmt.Errorf("decode FastCQ response: %w", err)
	}
	if !reply.OK {
		return errors.New(reply.Error)
	}
	if result == nil {
		return nil
	}
	if err := json.Unmarshal(reply.Result, result); err != nil {
		return fmt.Errorf("decode FastCQ result: %w", err)
	}
	return nil
}

func takeString(value *C.char) string {
	if value == nil {
		return ""
	}
	defer C.fastcq_string_free(value)
	return C.GoString(value)
}
