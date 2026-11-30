#ifndef FASTCQ_GO_BINDING_H
#define FASTCQ_GO_BINDING_H

#include <stdint.h>

typedef struct FastCqFfiHandle FastCqFfiHandle;

FastCqFfiHandle *fastcq_open(const char *database_path, const char *index_storage_root, char **error_out);
void fastcq_close(FastCqFfiHandle *handle);
void fastcq_string_free(char *value);
char *fastcq_index_worktree(FastCqFfiHandle *handle, const char *repository_root, const char *revision);
char *fastcq_index_git_history(FastCqFfiHandle *handle, const char *repository_root);
char *fastcq_watch_start(FastCqFfiHandle *handle, const char *repository_root);
char *fastcq_watch_stop(FastCqFfiHandle *handle, uint64_t watcher_id);
char *fastcq_find_symbol(FastCqFfiHandle *handle, const char *name, uint64_t limit);
char *fastcq_get_current_ast(FastCqFfiHandle *handle, const char *path, uint64_t max_nodes);

#endif
