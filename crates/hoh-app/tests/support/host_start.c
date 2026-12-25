/*
 * LD_PRELOAD shim for hoh-app's host_arenas tests (T10-RSS, DC-RSS): what a host's start looks like from inside.
 *   T10RSS_STARTS=<file>     every program image that starts appends its pid and a line feed to that file, before main.
 *   T10RSS_NEW, T10RSS_OLD   every such image first renames the former onto the latter: an upgrade that comes between
 *                            the first image's exec and its main. Once it is done there is nothing left to rename.
 *   T10RSS_NO_EXEC=<errno>   a process cannot execute /proc/self/exe: execvp fails with that errno.
 * Everything else goes to the kernel and libc as it is.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

__attribute__((constructor)) static void started(void) {
    const char *new = getenv("T10RSS_NEW"), *old = getenv("T10RSS_OLD"), *starts = getenv("T10RSS_STARTS");
    if (new && old) rename(new, old);
    if (!starts) return;
    char line[32];
    int length = snprintf(line, sizeof line, "%d\n", (int)getpid());
    int fd = open(starts, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (fd < 0 || write(fd, line, length) != length) abort();
    close(fd);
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
