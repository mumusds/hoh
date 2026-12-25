/*
 * LD_PRELOAD shim for hoh-app's host_arenas tests (T10-RSS, DC-RSS): what a host's start looks like from inside.
 *   T10RSS_STARTS=<file>     every program image that starts appends a line to that file, before main: its pid, its first
 *                            argument, its MALLOC_ARENA_MAX and its HOH_HOST_ARENAS ("unset" for one it has not).
 *   T10RSS_NEW, T10RSS_OLD   every such image first renames the former onto the latter: an upgrade that comes between
 *                            the first image's exec and its main. Once it is done there is nothing left to rename.
 *   T10RSS_NO_EXEC=<errno>   a process cannot execute /proc/self/exe: execvp fails with that errno.
 *   T10RSS_CLOSE=<n>         in the host's image that has a mark (n = 2, where the descriptor is opened too) or has none
 *                            (n = 1) the first close of descriptor 9 closes it and fails with EIO.
 *   T10RSS_NO_NAME=<errno>   a process cannot write its own name: /proc/self/comm opens for reading only.
 *   T10RSS_NO_START=<n> <k>  in the host's image that has a mark (n = 2) or has none (n = 1) the first k opens of its own
 *                            /proc/<pid>/stat fail with EIO: it cannot read its start time.
 * Everything else goes to the kernel and libc as it is.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int closes, unread;

__attribute__((constructor)) static void started(int argc, char **argv) {
    const char *new = getenv("T10RSS_NEW"), *old = getenv("T10RSS_OLD"), *starts = getenv("T10RSS_STARTS");
    const char *limit = getenv("MALLOC_ARENA_MAX"), *mark = getenv("HOH_HOST_ARENAS"), *fails = getenv("T10RSS_CLOSE");
    const char *first = argc > 1 ? argv[1] : "-";
    if (new && old) rename(new, old);
    if (fails && strcmp(first, "__host") == 0 && atoi(fails) == (mark ? 2 : 1)) {
        if (mark) dup2(0, 9);
        closes = 1;
    }
    const char *hidden = getenv("T10RSS_NO_START");
    int image = 0, opens = 0;
    if (hidden && strcmp(first, "__host") == 0 && sscanf(hidden, "%d %d", &image, &opens) == 2 && image == (mark ? 2 : 1))
        unread = opens;
    if (!starts) return;
    char line[1024];
    int length = snprintf(line, sizeof line, "%d %s %s %s\n", (int)getpid(), first, limit ? limit : "unset",
                          mark ? mark : "unset");
    int fd = open(starts, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (length >= (int)sizeof line || fd < 0 || write(fd, line, length) != length) abort();
    close(fd);
}

int close(int fd) {
    int (*real)(int) = (int (*)(int))dlsym(RTLD_NEXT, "close");
    if (fd != 9 || !closes) return real(fd);
    closes = 0;
    real(fd);
    errno = EIO;
    return -1;
}

int open64(const char *file, int flags, ...) {
    va_list more;
    va_start(more, flags);
    mode_t mode = flags & O_CREAT ? va_arg(more, mode_t) : 0;
    va_end(more);
    const char *with = getenv("T10RSS_NO_NAME");
    if (with && (flags & O_ACCMODE) != O_RDONLY && strcmp(file, "/proc/self/comm") == 0) {
        errno = atoi(with);
        return -1;
    }
    char own[64];
    snprintf(own, sizeof own, "/proc/%d/stat", (int)getpid());
    if (unread > 0 && strcmp(file, own) == 0) {
        unread--;
        errno = EIO;
        return -1;
    }
    int (*real)(const char *, int, ...) = (int (*)(const char *, int, ...))dlsym(RTLD_NEXT, "open64");
    return real(file, flags, mode);
}

int execvp(const char *file, char *const argv[]) {
    const char *with = getenv("T10RSS_NO_EXEC");
    if (with && strcmp(file, "/proc/self/exe") == 0) {
        errno = atoi(with);
        return -1;
    }
    int (*real)(const char *, char *const[]) = (int (*)(const char *, char *const[]))dlsym(RTLD_NEXT, "execvp");
    return real(file, argv);
}
