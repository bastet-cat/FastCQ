// fastcq-git connects local Git lifecycle events to FastCQ indexing.
package main

import (
	"errors"
	"flag"
	"fmt"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	fastcq "github.com/bastet-cat/FastCQ/bindings/go"
)

const marker = "# managed by fastcq-git; do not edit this line"

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "fastcq-git:", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: fastcq-git <install|uninstall|hook|push|pull> [options]")
	}
	switch args[0] {
	case "install":
		return install(args[1:])
	case "uninstall":
		return uninstall(args[1:])
	case "hook":
		if len(args) < 2 {
			return errors.New("usage: fastcq-git hook <post-commit|post-merge|post-rewrite>")
		}
		if os.Getenv("FASTCQ_GIT_WRAPPED") == "1" {
			return nil
		}
		return indexRepository()
	case "push", "pull":
		return gitWrapper(args[0], args[1:])
	default:
		return fmt.Errorf("unknown command %q", args[0])
	}
}

func install(args []string) error {
	flags := flag.NewFlagSet("install", flag.ContinueOnError)
	repository := flags.String("repo", ".", "Git working tree")
	indexRoot := flags.String("index-root", "", "Maat index storage root")
	remote := flags.String("remote", "", "Git remote used to derive the index path (defaults to upstream or origin)")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if *indexRoot == "" {
		return errors.New("--index-root is required")
	}
	root, err := repositoryRoot(*repository)
	if err != nil {
		return err
	}
	indexRootPath, err := filepath.Abs(*indexRoot)
	if err != nil {
		return fmt.Errorf("resolve index storage root: %w", err)
	}
	selectedRemote, _, err := selectRemote(root, *remote)
	if err != nil {
		return err
	}
	database, err := databasePath(root, indexRootPath, selectedRemote)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(database), 0o755); err != nil {
		return fmt.Errorf("create repository index directory: %w", err)
	}
	bin, err := os.Executable()
	if err != nil {
		return fmt.Errorf("locate fastcq-git executable: %w", err)
	}
	bin, err = filepath.Abs(bin)
	if err != nil {
		return err
	}
	for key, value := range map[string]string{"fastcq.indexStorageRoot": indexRootPath} {
		if err := git(root, "config", "--local", key, value); err != nil {
			return fmt.Errorf("save %s: %w", key, err)
		}
	}
	_ = git(root, "config", "--local", "--unset", "fastcq.remote")
	if selectedRemote != "" {
		if err := git(root, "config", "--local", "fastcq.remote", selectedRemote); err != nil {
			return fmt.Errorf("save selected Git remote: %w", err)
		}
	}
	hooks, err := hooksDirectory(root)
	if err != nil {
		return err
	}
	for _, name := range []string{"post-commit", "post-merge", "post-rewrite"} {
		if err := installHook(hooks, name, bin); err != nil {
			return err
		}
	}
	fmt.Printf("FastCQ Git hooks installed for %s\nIndex database: %s\n", root, database)
	return nil
}

func installHook(hooks, name, bin string) error {
	if err := os.MkdirAll(hooks, 0o755); err != nil {
		return fmt.Errorf("create hooks directory: %w", err)
	}
	hook := filepath.Join(hooks, name)
	backup := hook + ".fastcq-original"
	if current, err := os.ReadFile(hook); err == nil && strings.Contains(string(current), marker) {
		return nil
	} else if err != nil && !errors.Is(err, os.ErrNotExist) {
		return fmt.Errorf("read %s hook: %w", name, err)
	}
	if _, err := os.Stat(backup); err == nil {
		return fmt.Errorf("refusing to overwrite existing hook backup %s", backup)
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	if _, err := os.Stat(hook); err == nil {
		if err := os.Rename(hook, backup); err != nil {
			return fmt.Errorf("preserve existing %s hook: %w", name, err)
		}
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	script := "#!/bin/sh\n" + marker + "\n"
	script += "original=" + shellQuote(backup) + "\n"
	script += "if [ -x \"$original\" ]; then \"$original\" \"$@\" || exit $?; fi\n"
	script += "exec " + shellQuote(bin) + " hook " + shellQuote(name) + " \"$@\"\n"
	if err := os.WriteFile(hook, []byte(script), 0o755); err != nil {
		if _, statErr := os.Stat(backup); statErr == nil {
			_ = os.Rename(backup, hook)
		}
		return fmt.Errorf("install %s hook: %w", name, err)
	}
	return nil
}

func uninstall(args []string) error {
	flags := flag.NewFlagSet("uninstall", flag.ContinueOnError)
	repository := flags.String("repo", ".", "Git working tree")
	if err := flags.Parse(args); err != nil {
		return err
	}
	root, err := repositoryRoot(*repository)
	if err != nil {
		return err
	}
	hooks, err := hooksDirectory(root)
	if err != nil {
		return err
	}
	for _, name := range []string{"post-commit", "post-merge", "post-rewrite"} {
		hook := filepath.Join(hooks, name)
		contents, readErr := os.ReadFile(hook)
		if errors.Is(readErr, os.ErrNotExist) {
			continue
		}
		if readErr != nil {
			return readErr
		}
		if !strings.Contains(string(contents), marker) {
			continue
		}
		if err := os.Remove(hook); err != nil {
			return err
		}
		backup := hook + ".fastcq-original"
		if _, err := os.Stat(backup); err == nil {
			if err := os.Rename(backup, hook); err != nil {
				return fmt.Errorf("restore %s hook: %w", name, err)
			}
		}
	}
	for _, key := range []string{"fastcq.remote", "fastcq.indexStorageRoot"} {
		_ = git(root, "config", "--local", "--unset", key)
	}
	fmt.Printf("FastCQ Git hooks removed for %s\n", root)
	return nil
}

func gitWrapper(command string, args []string) error {
	root, err := repositoryRoot(".")
	if err != nil {
		return err
	}
	cmd := exec.Command("git", append([]string{"-C", root, command}, args...)...)
	cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
	cmd.Env = append(os.Environ(), "FASTCQ_GIT_WRAPPED=1")
	if err := cmd.Run(); err != nil {
		return err
	}
	// A successful Git operation is the trigger boundary. Indexing is safe to
	// retry and does not alter Git's refs or working tree.
	return indexRepository()
}

func indexRepository() error {
	root, err := repositoryRoot(".")
	if err != nil {
		return err
	}
	indexRoot, err := gitConfig(root, "fastcq.indexStorageRoot")
	if err != nil {
		return errors.New("FastCQ index storage root is not configured; run fastcq-git install first")
	}
	remote, _ := gitConfig(root, "fastcq.remote")
	database, err := databasePath(root, indexRoot, remote)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(database), 0o755); err != nil {
		return fmt.Errorf("create repository index directory: %w", err)
	}
	client, err := fastcq.Open(fastcq.Config{DatabasePath: database, IndexStorageRoot: indexRoot})
	if err != nil {
		return err
	}
	defer client.Close()
	summary, err := client.IndexGitHistory(root)
	if err != nil {
		return err
	}
	fmt.Printf("Indexed %d reachable commits, %d parsed blobs\n", summary.ReachableCommits, summary.ParsedBlobs)
	return nil
}

func repositoryRoot(path string) (string, error) {
	output, err := exec.Command("git", "-C", path, "rev-parse", "--show-toplevel").Output()
	if err != nil {
		return "", fmt.Errorf("resolve Git working tree: %w", err)
	}
	return strings.TrimSpace(string(output)), nil
}

func hooksDirectory(root string) (string, error) {
	if configured, err := exec.Command("git", "-C", root, "config", "--path", "--get", "core.hooksPath").Output(); err == nil {
		path := strings.TrimSpace(string(configured))
		if !filepath.IsAbs(path) {
			path = filepath.Join(root, path)
		}
		return filepath.Clean(path), nil
	}
	path, err := exec.Command("git", "-C", root, "rev-parse", "--git-path", "hooks").Output()
	if err != nil {
		return "", fmt.Errorf("resolve Git hooks directory: %w", err)
	}
	resolved := strings.TrimSpace(string(path))
	if !filepath.IsAbs(resolved) {
		resolved = filepath.Join(root, resolved)
	}
	return filepath.Clean(resolved), nil
}

func git(root string, args ...string) error {
	command := exec.Command("git", append([]string{"-C", root}, args...)...)
	command.Stdout, command.Stderr = os.Stdout, os.Stderr
	return command.Run()
}

func gitConfig(root, key string) (string, error) {
	output, err := exec.Command("git", "-C", root, "config", "--local", "--get", key).Output()
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(string(output)), nil
}

func databasePath(root, indexRoot, configuredRemote string) (string, error) {
	remoteName, remoteURL, err := selectRemote(root, configuredRemote)
	if err != nil {
		return "", err
	}
	var parts []string
	if remoteName != "" {
		provider, owner, repository, err := remotePath(remoteURL)
		if err != nil {
			return "", fmt.Errorf("derive index path from remote %q: %w", remoteName, err)
		}
		parts = append(parts, provider)
		parts = append(parts, owner...)
		parts = append(parts, repository)
	} else {
		machine, err := os.Hostname()
		if err != nil || strings.TrimSpace(machine) == "" {
			machine = "unknown"
		}
		repository := filepath.Base(root)
		parts = []string{"local", safePathSegment(machine), safePathSegment(repository)}
	}
	parts = append([]string{indexRoot}, parts...)
	return filepath.Join(append(parts, "fastcq.cqdb")...), nil
}

func selectRemote(root, requested string) (name, remoteURL string, err error) {
	remotesOutput, err := exec.Command("git", "-C", root, "remote").Output()
	if err != nil {
		return "", "", fmt.Errorf("list Git remotes: %w", err)
	}
	remotes := strings.Fields(string(remotesOutput))
	if requested != "" {
		return readRemoteURL(root, requested)
	}
	if len(remotes) == 0 {
		return "", "", nil
	}
	if configured, configErr := gitConfig(root, "fastcq.remote"); configErr == nil && configured != "" {
		return readRemoteURL(root, configured)
	}
	if branch, branchErr := exec.Command("git", "-C", root, "branch", "--show-current").Output(); branchErr == nil {
		upstream, upstreamErr := gitConfig(root, "branch."+strings.TrimSpace(string(branch))+".remote")
		if upstreamErr == nil && upstream != "" && upstream != "." {
			return readRemoteURL(root, upstream)
		}
	}
	for _, remote := range remotes {
		if remote == "origin" {
			return readRemoteURL(root, remote)
		}
	}
	if len(remotes) == 1 {
		return readRemoteURL(root, remotes[0])
	}
	return "", "", errors.New("repository has multiple Git remotes; select one with --remote")
}

func readRemoteURL(root, remote string) (string, string, error) {
	remoteURL, err := gitConfig(root, "remote."+remote+".url")
	if err != nil || remoteURL == "" {
		return "", "", fmt.Errorf("Git remote %q has no URL", remote)
	}
	return remote, remoteURL, nil
}

func remotePath(remote string) (provider string, owner []string, repository string, err error) {
	var host, path string
	if strings.Contains(remote, "://") {
		parsed, parseErr := url.Parse(remote)
		if parseErr != nil || parsed.Hostname() == "" {
			return "", nil, "", errors.New("invalid remote URL")
		}
		host, path = parsed.Hostname(), parsed.Path
	} else {
		separator := strings.LastIndex(remote, ":")
		if separator < 0 {
			return "", nil, "", errors.New("unsupported remote URL")
		}
		authority := remote[:separator]
		if at := strings.LastIndex(authority, "@"); at >= 0 {
			authority = authority[at+1:]
		}
		host, path = authority, remote[separator+1:]
	}
	host = strings.ToLower(strings.Split(host, ":")[0])
	segments := strings.Split(strings.Trim(path, "/"), "/")
	if len(segments) < 2 {
		return "", nil, "", errors.New("remote URL must contain an owner and repository")
	}
	repository = strings.TrimSuffix(segments[len(segments)-1], ".git")
	owner = segments[:len(segments)-1]
	provider, err = checkedPathSegment(host)
	if err != nil {
		return "", nil, "", fmt.Errorf("invalid remote host: %w", err)
	}
	for i, segment := range owner {
		owner[i], err = checkedPathSegment(segment)
		if err != nil {
			return "", nil, "", fmt.Errorf("invalid remote owner path: %w", err)
		}
	}
	repository, err = checkedPathSegment(repository)
	if err != nil {
		return "", nil, "", fmt.Errorf("invalid remote repository name: %w", err)
	}
	return provider, owner, repository, nil
}

func safePathSegment(value string) string {
	value = strings.TrimSpace(value)
	if value == "" || value == "." || value == ".." || strings.ContainsAny(value, "/\\") || strings.IndexByte(value, 0) >= 0 {
		return "_"
	}
	return value
}

func checkedPathSegment(value string) (string, error) {
	if value == "" || value == "." || value == ".." || strings.ContainsAny(value, "/\\") || strings.IndexByte(value, 0) >= 0 {
		return "", errors.New("empty or unsafe path component")
	}
	return value, nil
}

func shellQuote(value string) string {
	return "'" + strings.ReplaceAll(value, "'", "'\"'\"'") + "'"
}
