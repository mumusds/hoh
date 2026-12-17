/*
 * LD_PRELOAD shim for hoh-app's hostfd01 tests (DC-HOSTFD01 H3). It stands in for a kernel that refuses what a starting
 * host does with the descriptors it inherited:
 *   HOSTFD01_CLOSE=<errno>  the first close of descriptor 9 in a process fails with that errno and closes nothing.
 *   HOSTFD01_LIST=<errno>   the directory /proc/self/fd cannot be opened: opendir fails with that errno.
 * Everything else goes to the kernel and libc as it is.
 */
#define _GNU_SOURCE
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

int close(int fd) {
    static int failed;
    const char *with = getenv("HOSTFD01_CLOSE");
    if (with && fd == 9 && !failed) {
        failed = 1;
        errno = atoi(with);
        return -1;
    }
    return (int)syscall(SYS_close, fd);
}

DIR *opendir(const char *name) {
    const char *with = getenv("HOSTFD01_LIST");
    if (with && strcmp(name, "/proc/self/fd") == 0) {
        errno = atoi(with);
        return NULL;
    }
    DIR *(*real)(const char *) = (DIR * (*)(const char *)) dlsym(RTLD_NEXT, "opendir");
    return real(name);
}
