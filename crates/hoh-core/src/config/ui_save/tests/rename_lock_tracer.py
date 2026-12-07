"""Trace one child and probe the writers' lock at the first rename-family syscall.

The crate forbids unsafe Rust, so the exclusive flock is observed from this same-user
tracer. libtest runs the test body on a worker thread, not the thread-group leader, so
every thread in /proc/<pid>/task is attached before the child is released. A probe of
the leader alone sees only its restart_syscall and misses rename(2) on the worker.
Syscall entry is rax == -ENOSYS. Stderr is fixed phrases only: environment values and
paths are never printed. The only process this script signals is the child it forked,
and only when /proc/<pid>/stat start ticks still match.
"""

import ctypes
import errno
import fcntl
import os
import signal
import sys
import time

PTRACE_ATTACH = 16
PTRACE_SYSCALL = 24
PTRACE_SETOPTIONS = 0x4200
PTRACE_GETREGS = 12
PTRACE_GETEVENTMSG = 0x4201
PTRACE_O_TRACESYSGOOD = 1
PTRACE_O_TRACEFORK = 0x00000002
PTRACE_O_TRACEVFORK = 0x00000004
PTRACE_O_TRACECLONE = 0x00000008
PTRACE_O_TRACEEXEC = 0x00000010
TRACE_OPTS = (
    PTRACE_O_TRACESYSGOOD
    | PTRACE_O_TRACEFORK
    | PTRACE_O_TRACEVFORK
    | PTRACE_O_TRACECLONE
    | PTRACE_O_TRACEEXEC
)
# fork, vfork, clone, exec. The new task is reported stopped and is already traced.
FOLLOW_EVENTS = {1, 2, 3, 4}
SYSCALL_SIG = signal.SIGTRAP | 0x80
ENOSYS = 38
# Non-leader threads (libtest's worker) are clone children. waitpid misses their
# stops unless __WALL is set, and the tracer then blocks forever on the leader.
WALL = 0x40000000
RENAME = {82, 264, 316}
PTRACE_DETACH = 17
TEST = "config::ui_save::tests::s1::test_016_03_writers_lock_is_held_exclusively_at_rename"


class UserRegs(ctypes.Structure):
    _fields_ = [
        (name, ctypes.c_ulonglong)
        for name in (
            "r15",
            "r14",
            "r13",
            "r12",
            "rbp",
            "rbx",
            "r11",
            "r10",
            "r9",
            "r8",
            "rax",
            "rcx",
            "rdx",
            "rsi",
            "rdi",
            "orig_rax",
            "rip",
            "cs",
            "eflags",
            "rsp",
            "ss",
            "fs_base",
            "gs_base",
            "ds",
            "es",
            "fs",
            "gs",
        )
    ]


libc = ctypes.CDLL(None, use_errno=True)
libc.ptrace.restype = ctypes.c_long
libc.ptrace.argtypes = [ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]


def ptrace(request, pid, addr, data):
    ctypes.set_errno(0)
    ret = libc.ptrace(request, pid, addr, data)
    if ret == -1:
        err = ctypes.get_errno()
        if err:
            raise OSError(err, os.strerror(err))
    return ret


def start_ticks(pid):
    try:
        with open(f"/proc/{pid}/stat", "r", encoding="ascii", errors="replace") as handle:
            text = handle.read()
    except OSError:
        return None
    rest = text.rsplit(")", 1)[-1].split()
    if len(rest) < 20:
        return None
    return rest[19]


def kill_if_same(pid, started):
    if started is None or start_ticks(pid) != started:
        return
    for tid in list_tids(pid):
        try:
            ptrace(PTRACE_DETACH, tid, 0, signal.SIGKILL)
        except OSError:
            try:
                ptrace(PTRACE_SYSCALL, tid, 0, signal.SIGKILL)
            except OSError:
                pass
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass
    deadline = time.time() + 2
    while time.time() < deadline:
        try:
            wpid, _status = os.waitpid(-1, os.WNOHANG | WALL)
        except ChildProcessError:
            return
        if wpid == 0:
            time.sleep(0.01)
            continue
        if start_ticks(pid) != started:
            return


def write_text(path, text):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        os.write(fd, text.encode())
    finally:
        os.close(fd)


def flock_probe(lock_path):
    try:
        fd = os.open(lock_path, os.O_RDWR)
    except OSError:
        return "error"
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            if exc.errno in (errno.EAGAIN, errno.EWOULDBLOCK):
                return "wouldblock"
            return "error"
        try:
            fcntl.flock(fd, fcntl.LOCK_UN)
        except OSError:
            return "error"
        return "acquired"
    finally:
        os.close(fd)


def list_tids(pid):
    try:
        names = os.listdir(f"/proc/{pid}/task")
    except OSError:
        return []
    tids = []
    for name in names:
        try:
            tids.append(int(name))
        except ValueError:
            continue
    return tids


def wait_any(deadline):
    while True:
        if time.time() > deadline:
            raise TimeoutError("ptrace wait timed out")
        try:
            wpid, status = os.waitpid(-1, os.WNOHANG | WALL)
        except ChildProcessError as exc:
            raise OSError(errno.ECHILD, "waitpid") from exc
        if wpid != 0:
            return wpid, status
        time.sleep(0.005)


def event_code(status):
    if os.WIFSTOPPED(status) and os.WSTOPSIG(status) == signal.SIGTRAP:
        return (status >> 16) & 0xFFFF
    return 0


def get_event_msg(tid):
    msg = ctypes.c_ulong()
    ptrace(PTRACE_GETEVENTMSG, tid, 0, ctypes.addressof(msg))
    return int(msg.value)


def child_exec(binary, mode, root):
    try:
        out = os.open(
            os.path.join(root, "child-stdio"),
            os.O_WRONLY | os.O_CREAT | os.O_TRUNC,
            0o600,
        )
        os.dup2(out, 1)
        os.dup2(out, 2)
        os.close(out)
        os.environ["HOH_M4T08S1_LOCK_AT_RENAME"] = mode
        os.environ["HOH_M4T08S1_LOCK_AT_RENAME_ROOT"] = root
        os.execv(binary, [binary, "--exact", TEST, "--nocapture"])
    except OSError:
        os._exit(127)


def attach_all(pid, deadline):
    """Stop every current thread and arm clone tracing before the child may run the save."""
    state = {}
    idle_passes = 0
    while idle_passes < 2:
        if time.time() > deadline:
            raise TimeoutError("ptrace wait timed out")
        progress = False
        for tid in list_tids(pid):
            if tid in state:
                continue
            try:
                ptrace(PTRACE_ATTACH, tid, 0, 0)
            except OSError as exc:
                if exc.errno in (errno.ESRCH, errno.EPERM):
                    continue
                raise
            state[tid] = "attaching"
            progress = True
        pending = [tid for tid, phase in state.items() if phase == "attaching"]
        if not pending:
            idle_passes += 1 if not progress else 0
            if idle_passes < 2:
                time.sleep(0.01)
            continue
        idle_passes = 0
        tid, status = wait_any(deadline)
        if tid not in state:
            state[tid] = "attaching"
        if os.WIFEXITED(status) or os.WIFSIGNALED(status):
            state.pop(tid, None)
            if tid == pid:
                raise OSError(errno.ECHILD, "child exited during attach")
            continue
        if not os.WIFSTOPPED(status):
            continue
        ptrace(PTRACE_SETOPTIONS, tid, 0, TRACE_OPTS)
        state[tid] = "stopped"
    stopped = [tid for tid, phase in state.items() if phase == "stopped"]
    if not stopped:
        raise OSError(errno.ECHILD, "attach did not stop the child")
    return stopped


def resume_all(tids):
    alive = []
    for tid in tids:
        try:
            ptrace(PTRACE_SYSCALL, tid, 0, 0)
        except OSError as exc:
            if exc.errno == errno.ESRCH:
                continue
            raise
        alive.append(tid)
    return set(alive)


def finish(root, probed, seen, threads, code, signaled):
    write_text(os.path.join(root, "rename-probe"), probed or "missing")
    body = " ".join(str(number) for number in seen[:40])
    write_text(
        os.path.join(root, "rename-syscalls"),
        f"threads={threads} {body}".strip() + "\n",
    )
    if signaled:
        sys.stderr.write("child signaled\n")
        sys.exit(4)
    if code is None:
        sys.stderr.write("ptrace failed errno=10\n")
        sys.exit(2)
    if code != 0:
        sys.stderr.write(f"child exit {code}\n")
        sys.exit(3)
    if probed is None:
        sys.stderr.write("no rename syscall\n")
        sys.exit(4)


def main():
    binary, mode, root = sys.argv[1], sys.argv[2], sys.argv[3]
    pid = os.fork()
    if pid == 0:
        child_exec(binary, mode, root)
    started = start_ticks(pid)
    deadline = time.time() + 25
    probed = None
    seen = []
    threads = 0
    try:
        ready = os.path.join(root, "child-ready")
        while not os.path.exists(ready):
            wpid, status = os.waitpid(pid, os.WNOHANG)
            if wpid == pid:
                write_text(os.path.join(root, "rename-probe"), "error")
                sys.stderr.write("child exited before ready\n")
                if os.WIFEXITED(status):
                    sys.stderr.write(f"child exit {os.WEXITSTATUS(status)}\n")
                sys.exit(2)
            if time.time() > deadline:
                write_text(os.path.join(root, "rename-probe"), "error")
                sys.stderr.write("child never became ready\n")
                sys.exit(2)
            time.sleep(0.01)
        stopped = attach_all(pid, deadline)
        threads = len(stopped)
        fd = os.open(os.path.join(root, "child-go"), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.close(fd)
        alive = resume_all(stopped)
        while alive:
            tid, status = wait_any(deadline)
            if os.WIFEXITED(status) or os.WIFSIGNALED(status):
                alive.discard(tid)
                leader_done = tid == pid or not alive
                if not leader_done:
                    continue
                code = os.WEXITSTATUS(status) if os.WIFEXITED(status) else None
                finish(root, probed, seen, threads, code, os.WIFSIGNALED(status))
                return
            if not os.WIFSTOPPED(status):
                continue
            sig = os.WSTOPSIG(status)
            if sig == SYSCALL_SIG:
                regs = UserRegs()
                ptrace(PTRACE_GETREGS, tid, 0, ctypes.addressof(regs))
                if ctypes.c_longlong(regs.rax).value == -ENOSYS:
                    number = int(regs.orig_rax)
                    if len(seen) < 40:
                        seen.append(number)
                    if probed is None and number in RENAME:
                        probed = flock_probe(os.path.join(root, ".hoh", "config.toml.lock"))
                ptrace(PTRACE_SYSCALL, tid, 0, 0)
                continue
            if sig == signal.SIGTRAP and event_code(status) in FOLLOW_EVENTS:
                try:
                    new_tid = get_event_msg(tid)
                except OSError:
                    new_tid = 0
                if new_tid and new_tid not in alive:
                    try:
                        ptrace(PTRACE_SETOPTIONS, new_tid, 0, TRACE_OPTS)
                        ptrace(PTRACE_SYSCALL, new_tid, 0, 0)
                        alive.add(new_tid)
                    except OSError as exc:
                        if exc.errno != errno.ESRCH:
                            raise
                ptrace(PTRACE_SYSCALL, tid, 0, 0)
                continue
            inject = 0 if sig in (signal.SIGSTOP, signal.SIGTRAP) else sig
            ptrace(PTRACE_SYSCALL, tid, 0, inject)
        finish(root, probed, seen, threads, 0, False)
    except OSError as exc:
        write_text(os.path.join(root, "rename-probe"), probed or "error")
        write_text(
            os.path.join(root, "rename-syscalls"),
            f"threads={threads} " + " ".join(str(number) for number in seen[:40]) + "\n",
        )
        err = exc.errno if exc.errno is not None else 0
        if exc.strerror == "attach did not stop the child":
            sys.stderr.write("attach did not stop the child\n")
        else:
            sys.stderr.write(f"ptrace failed errno={err}\n")
        sys.exit(2)
    except TimeoutError:
        write_text(os.path.join(root, "rename-probe"), probed or "error")
        write_text(
            os.path.join(root, "rename-syscalls"),
            f"threads={threads} " + " ".join(str(number) for number in seen[:40]) + "\n",
        )
        sys.stderr.write("ptrace wait timed out\n")
        sys.exit(2)
    finally:
        kill_if_same(pid, started)


if __name__ == "__main__":
    main()
