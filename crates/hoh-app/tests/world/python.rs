//! `python3 -c SCRIPT ARGS..` with an input, for the many short scripts by which the tests read and seed a store. Each
//! runs in a process of its own, forked by an interpreter that already waits and has the script's own `import`s behind
//! it, which takes about 3 ms where a start takes about 22 ms (INT-SPEED-2, docs/22-tooling.md).
//!
//! The same as with a started `python3`: the script's arguments and stdin, and of the process that runs it the status,
//! the stdout and the stderr. Not the same, so not for a script to which it matters: the hash seed is the waiting
//! interpreter's, so `hash` of a text is equal in two scripts; the script's process alone is waited for, so what a process
//! it leaves behind writes later is lost; environment and working directory are those of the interpreter's start.

use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, Error, Read as _, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::{Mutex, PoisonError};

/// The waiting interpreter. A request is a line with the lengths of its parts, then the parts: the script, its input, its
/// arguments. The forked process gets files of its own as its descriptors 0, 1 and 2, runs the script as `__main__` and
/// ends as the interpreter ends it (an error's traceback and status 1 included). The answer is a line with the wait
/// status and the two lengths, then what the process wrote. It ends when its input does: with the test process.
const WAITING: &str = "import ast, importlib, os, sys
ask, answer = os.fdopen(os.dup(0), 'rb'), os.fdopen(os.dup(1), 'wb')
pid = None
for line in ask:
    script, given, *args = [ask.read(int(n)) for n in line.split()]
    try:
        for node in ast.parse(script).body:
            for name in node.names if isinstance(node, ast.Import) else []:
                importlib.import_module(name.name)
    except BaseException:
        pass  # whatever it is, the script's own process meets it again and says so
    files = [os.memfd_create(name) for name in ('stdin', 'stdout', 'stderr')]
    with open(files[0], 'wb', closefd=False) as f:
        f.write(given)
    os.lseek(files[0], 0, os.SEEK_SET)
    pid = os.fork()
    if pid == 0:
        break
    _, status = os.waitpid(pid, 0)
    wrote = []
    for file in files[1:]:
        os.lseek(file, 0, os.SEEK_SET)
        with open(file, 'rb', closefd=False) as f:
            wrote.append(f.read())
    for file in files:
        os.close(file)
    answer.write(b'%d %d %d\\n' % (status, len(wrote[0]), len(wrote[1])) + wrote[0] + wrote[1])
    answer.flush()
if pid == 0:
    ask.close()
    answer.close()
    for at, file in enumerate(files):
        os.dup2(file, at)
        os.close(file)
    sys.argv = ['-c', *map(os.fsdecode, args)]
    exec(compile(script, '<string>', 'exec'), {'__name__': '__main__'})
";

struct Waiting {
    /// Before the process in the order of the fields: its input ends first.
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _process: Child,
}

/// Those that no script uses now. A caller takes one or starts one, so a script that waits for a lock of the store keeps no
/// other test's waiting.
static IDLE: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());

fn idle() -> std::sync::MutexGuard<'static, Vec<Waiting>> {
    IDLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `python3 -c script args..` gives, `input` on its stdin; the interpreter is the one of a world's tools.
pub fn run(script: &str, args: &[&OsStr], input: &str) -> std::io::Result<Output> {
    let taken = idle().pop();
    let mut waiting = match taken {
        Some(waiting) => waiting,
        None => {
            let python3 = super::found("python3").map_err(|e| Error::other(e.to_string()))?;
            let mut process = Command::new(python3)
                .args(["-c", WAITING])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let missing = || Error::other("a pipe of python3");
            Waiting {
                input: process.stdin.take().ok_or_else(missing)?,
                output: BufReader::new(process.stdout.take().ok_or_else(missing)?),
                _process: process,
            }
        }
    };
    let mut parts = vec![script.as_bytes(), input.as_bytes()];
    parts.extend(args.iter().map(|arg| arg.as_bytes()));
    let lengths: Vec<String> = parts.iter().map(|part| part.len().to_string()).collect();
    let mut request = format!("{}\n", lengths.join(" ")).into_bytes();
    request.extend(parts.concat());
    waiting.input.write_all(&request)?;
    let mut line = String::new();
    waiting.output.read_line(&mut line)?;
    let numbers: Vec<usize> = line.split_whitespace().flat_map(str::parse).collect();
    let [status, out, err] = numbers[..] else {
        return Err(Error::other(format!(
            "the waiting python3 answered {line:?}"
        )));
    };
    let status = i32::try_from(status).map_err(Error::other)?;
    let (mut stdout, mut stderr) = (vec![0; out], vec![0; err]);
    waiting.output.read_exact(&mut stdout)?;
    waiting.output.read_exact(&mut stderr)?;
    idle().push(waiting);
    Ok(Output {
        status: ExitStatus::from_raw(status),
        stdout,
        stderr,
    })
}
