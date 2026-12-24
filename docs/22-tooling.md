# 开发工具与环境脚本

本目录的脚本已作为开发包实现；目标 Rust 产品仍须开发。Python 只是开发辅助语言，不承担正式 HoH 循环。所有工具与脚本都拒绝以 root 运行原生 Agent。

## 环境准备与锁版本

`bootstrap.sh --yolo` 按需安装系统构建依赖、Node（满足 Pi 要求）、Rust、jsonschema 开发 venv 和缺少的原生 Agent；已有安装、认证和模型默认值保留。新安装的版本只解析一次，记录到 `.hoh-dev/*version.lock`，不在正在执行的 Run 里自动追最新版。Rust 产品由 Cargo.lock 与 rust-toolchain 进一步锁定，Web 由 package-lock 锁定。Node 包下载后核对官方 SHA256。

Pi 插件由 `tools/install_pi_plugins.py` 安装：只要 Pi 支持就带 `--approve`，版本与 npm integrity 固定在受版本控制的 `config/plugins.json`（安装时与 registry 比对，不符即 DEGRADED），安装状态记录在 `.hoh-dev/plugin-lock.json`。某个插件装不上时，它被记为 DEGRADED（附错误信息），其余插件与 bootstrap 继续（CR-001）。Pi 在非离线模式下启动时会自动安装 `.pi/settings.json` 中缺失的包，这一步不经过上述校验；因此 `tools/agent_task.py` 与 `scripts/start.sh` 都以 `PI_OFFLINE=1` 启动 Pi（Pi 1.5.0 源码确认离线时跳过缺失或版本不符的包，不安装），启动前用 `python3 tools/install_pi_plugins.py --verify` 核对每个已安装的项目包：版本须与 settings 一致，integrity 须等于锁中固定的值，非 npm 来源一律拒绝；有不符即拒绝启动（退出码 78）。未安装的包只记为 absent，Pi 不加载它。剩余风险：校验的是 npm 记录的 tarball integrity，不检测安装后磁盘上的改动；用户级 `~/.pi/agent/settings.json` 的包不在项目校验范围内，离线模式只保证启动时不会安装它们。之后 AI 必须读取已安装版本的配置 schema，明确 Smart Compact 可选记忆的关闭方式、Hermes 的项目作用域，以及 RPC 扩展 UI 的响应方式。无法证实的配置不能凭空生成。

`--skip-install` 不访问发行源，但会探测本机版本；返回 3 表示能力缺失。`--dry-run` 不写入、不下载、不调用模型。bootstrap 子 Shell 不会改变父 Shell 环境，**之后每个新 Shell 都要先 `source .hoh-dev/env.sh`**；它也会加载可选的、已被 gitignore 的 `.env`（见 `.env.example`）。脚本不能提供认证；`preflight --live` 需要显式选择，并可能产生模型费用。

## 任务台账

`tools/taskboard.py list|next|claim|set`：claim 原子领取并记录 owner 与 writer 标记；同一时间只允许一个 writer 任务，以台账中运行条目记录的 writer 标记为准，没有该标记的运行条目（未知任务或旧版 taskboard 写入）一律按 writer 处理（`next` 在已有写任务运行时只推荐非写任务）；依赖 outline 需求的 implement/verify/release 任务不可领取；状态迁移受限，重新打开已完成任务会阻塞已开始的下游任务。台账固定在主 worktree 的 `.hoh-dev/task-state.json`，链接 worktree（例如冻结的 soak 检出）共享同一台账。任务的 `acceptance`/`checks`/`profile` 字段与归属规则见 docs/08。

## 原生单次任务桥

先用 `tools/render_prompt.py` 把 `resources/prompts/{role}.md` 与项目/任务/证据 JSON 渲染成完整 Prompt，再调用：

```bash
source .hoh-dev/env.sh
python3 tools/render_prompt.py --role reviewer --context .hoh-dev/review-context.json --output .hoh-dev/reviewer-prompt.md
python3 tools/agent_task.py --agent codex --role reviewer --prompt-file .hoh-dev/reviewer-prompt.md --timeout 3600
# --agent 可选 codex、claude、pi、grok、agy；grok 以无头单轮方式运行（--prompt-file /dev/stdin --output-format streaming-messages-json --always-approve
# --background-wait-timeout <向上取整的 --timeout>），
# 只能在检查之外使用：live-session schema 不接受 grok，在 run_check 内调用会以 64 拒绝
# agy（Antigravity CLI，项目所有者 2026-11-25 提供，Gemini 4 Neon）同为自举助手：--dangerously-skip-permissions
# --input-format stream-json --output-format stream-json -p=，提示词作为一条 stream-json 用户消息从 stdin 送入；
# 用 --model gemini-4-neon-high 指定模型；同样只能在检查之外使用（run_check 内以 64 拒绝），提示词文件须为 UTF-8
```

真实任务必须引用当前 REQ 与候选，不能拿示例上下文验收。桥会探测实际 help（按整词匹配参数），记录 CLI 版本、会话 id 和解析出的模型，不把聊天中的“完成”当最终成功。Pi 的 JSON 单次进程退出，不能替代产品 Pi RPC 中对 `agent_settled` 的协商。

桥默认插入局部任务信封，并给子进程设置 `HOH_BOOTSTRAP_PARENT`，阻止下级会话递归启动顶层会话；委派会话（非 `--top-level`）另设 `HOH_DELEGATED_TASK=<role>`；顶层会话（`scripts/start.sh` 与 `--top-level`）不设它，而把 `HOH_TOP_LEVEL_SESSION` 设为与自己的 `HOH_BOOTSTRAP_PARENT` 相同的标识，并由其下的会话继承。`HOH_BOOTSTRAP_PARENT` 只表示“已在自举会话之内，不能再启动顶层会话”，顶层会话自己也带它，所以不能单凭它判断是否为委派会话；委派会话是带 `HOH_DELEGATED_TASK`，或 `HOH_BOOTSTRAP_PARENT` 指向别的会话（不等于 `HOH_TOP_LEVEL_SESSION`）的会话，后一条也覆盖旧版桥启动的会话。`--top-level` 只允许 commander/developer 角色，且只能在不处于任何自举会话中时使用。桥不重试、不调度下一任务、不充当总指挥。原生子进程的完成记录永远是 `product_accepted:false`。成功判定只看终态：Codex 的 `turn.completed`/`turn.failed`，Claude 的 `result`，Pi 的最后一条助手消息与 `auto_retry_end`；原生 CLI 自己重试的瞬时错误计入 `transient_errors`，不判失败。Pi JSON 模式的会话 id 取自首行 `{"type":"session","id":…}`。

**独立报告（`--report-out`，仅 qa/reviewer）：** 会话结束后，桥从最后一条助手消息的 ```hoh-report 代码块读取 `{role, status, scope, findings}`，补上 session_id（必须恰好一个）、candidate_id 与 spec_sha256（来自 run_check 设置的 `HOH_CANDIDATE_ID`、`HOH_SPEC_SHA256`）、raw_session 与 native_attempt 的路径和哈希，按 `contracts/independent-report.schema.json` 校验后写出。Agent 自己写身份或哈希字段会被拒绝（退出码 65，原因写入 attempt.json 的 `report_error`）。超时会终止本次进程组并保存失败；收到 SIGTERM 时记录 INTERRUPTED。在 `run_check` 之下运行时（存在 `HOH_EVIDENCE_DIR`），attempt 目录默认放在该检查的证据目录内，记录被测 candidate_id 与 check_id，并把观察到的会话追加到该检查的 `live-sessions.json`。这正是独立 QA/Review 检查应有的运行方式。SIGTERM/SIGHUP 会先停止原生进程组，再写入 INTERRUPTED 记录。

**agy 的输入与输出：** agy 1.5.17 的打印模式把 `-p` 的值当提示词，不从 stdin 读取纯文本；`-p=` 配合 `--input-format stream-json` 时逐行读取 `{"event":"user","message":{"role":"user","content":…}}`。桥把带信封的提示词包成这样一行写入 stdin，`prompt.md` 仍保存原文。输出事件为 `init`（`conversation_id` 与模型）、`step_update` 与最终的 `result`：会话 id 取 `conversation_id`，`result.status` 不是 `SUCCESS` 即判失败，最终文本取 `result.response`。打印模式会等根 Agent 启动的后台任务结束后再退出，桥的 `--timeout` 仍是上限。

**Grok 的后台等待：** 无头 Grok 在最后一轮结束后只等它启动的后台工作（后台 shell、monitor、子 Agent）600 s，到时停止这些工作并以 1 退出（grok 1.0.89 的 attempt df2c4c5c 如此丢失了工作，1.0.92 的内置文档仍写 10 分钟，BT-02）。桥因此给 Grok 加 `--background-wait-timeout`，取本次 `--timeout` 向上取整，让桥自己的截止时间生效。该参数不在 `grok --help` 中，桥先用 `grok --background-wait-timeout 1 --version` 探测；不支持它的 Grok 以 78 拒绝，不会静默丢失后台工作。桥的 `--timeout` 仍是整次会话的上限：比它更长的命令即便放在前台也会随会话被终止。

**审查块（qa/reviewer，未给 `--report-out`）：** 检查之外没有候选绑定，不能用 `--report-out`，桥输出的 `report` 因此为 null（BT-01）。这时桥把最后一条助手消息里的 ```hoh-report 代码块按 Agent 给出的原样（只做与 `--report-out` 相同的块、字段与 role 校验）写成 attempt 目录下的 `hoh-report.json`，并在输出的指针里给出 `"hoh_report": <路径>`；没有可用的块时为 null，原因写入 attempt.json 的 `hoh_report_error` 与 stderr，退出码不变。它只是 Agent 的陈述，不是独立报告，也不能作为验收证据。

## 检查计划、冻结候选与执行检查

测试计划是机器可读的检查计划（`contracts/check-plan.schema.json`，示例见 `examples/check-plan.json`，产品计划放在 `tests/check-plan.json`）。它为每个 check_id 声明 mode、argv、cwd、超时和必须产出的文件。实现阶段在 Git 中提交本次源码，保持工作区干净，日志输出放到被忽略的 `.hoh-dev/`：

```bash
python3 tools/preflight.py --output .hoh-dev/environment.json
python3 tools/candidate.py freeze \
  --spec docs/01-prd.md --environment .hoh-dev/environment.json \
  --test-plan tests/check-plan.json --out .hoh-dev/candidates/candidate-001.json
python3 tools/run_check.py --check-id unit \
  --candidate-file .hoh-dev/candidates/candidate-001.json --out .hoh-dev/evidence/candidate-001/unit
```

**检查专用安装快照 C'（ADR-045 决定 1–3、9；S2-b）：** `tools/agent_snapshot.py` 一次做出 claude、codex、pi 与 Node 的只读快照 `<根目录>/snap-<UTC yyyymmdd>-<闭包哈希前 12 位>/`。根目录是 `HOH_AGENT_SNAPSHOT_ROOT`，未设置时为 git common dir 的父目录的父目录下的 `hoh-agent-snapshots`（主检出与它的每个工作树得到同一个；不是 git 检出时 BLOCKED）；`make` 拒绝检出内与 `/tmp` 下的根目录。`make` 只读用户安装、不执行用户启动器，在 `<根目录>/.staging/` 暂存，对副本的 `--version`/`--help` 在 E-probe 环境（更新开关、移除 `PI_*`/`NODE_*`/`LD_*`/`CODEX_MANAGED_*`/`HOH_*` 与父会话变量、每次执行一个独占空目录作 HOME/XDG/各 Agent 目录/TMPDIR）里执行，登记 `snapshot.json`（版本行、semver、help 原文、`missing_flags`、闭包清单与哈希、用户安装前后观察）后原子落位；失败或被信号打断时只按登记的确切暂存路径清理：`make` 只登记自己成功创建的条目（`mkdir`、`symlink`、`O_CREAT|O_EXCL` 成功之后），去写位只碰这些条目；暂存目录里出现未登记的条目（含 `snapshot.json`）、带其他硬链接的文件、或不再是 `make` 记下的身份的条目时，清理在任何改动之前停止并保留暂存目录；探测进程组的终止、E-probe 目录与暂存目录的清理、`os.rename` 落位与恢复根目录 0555 都在推迟 SIGTERM/SIGHUP/SIGINT 的步骤里完成（处理函数暂换成只记录的函数，步骤结束后恢复并按原处理函数重新触发；线程信号掩码只管调用线程，挡不住投递到其他线程的信号）。`verify <C'>` 输出 OK/MODIFIED/NOT_REGISTERED（退出 0/1/3）：登记不合法（含清单行不合语法）为 NOT_REGISTERED；`snapshot.json` 有写位或 `st_nlink != 1`、每家 `launcher_sha256`/`implementation_sha256` 或 node 的 `sha256` 不等于登记清单里对应文件行的哈希、`implementation_relpath` 不在该 Agent 自己的子树里，均为 MODIFIED。`delete --path <C'> [--root <根目录>]` 只删本工具登记的直接子目录：先 lstat、核对归属、取 `.locks/<id>.lock` 的 `LOCK_EX|LOCK_NB`（锁文件以 `O_NONBLOCK` 打开且必须是普通文件；检查持 `LOCK_SH` 时拒绝）；持锁后复核目录与 `snapshot.json` 的身份（同一身份、同样字节、无写位、`st_nlink == 1`），预扫描没有任何问题（写位、硬链接、特殊文件、越界或悬空链接）且与登记清单逐行相等后，才自顶向下恢复写位、自底向上经 `dir_fd` 删除，`snapshot.json` 与目录本身最后删；每次 `fchmod` 或删除之前先核对该条目仍是预扫描（或工具自己上一次改动之后）记下的身份、文件只有一个链接，否则就地停止，快照之外共享 inode 的文件不会被改模式。固定的根（快照根目录、`.staging`、快照或暂存目录）之下，`make`、`delete`、`verify` 与清理逐级以 `openat(O_DIRECTORY|O_NOFOLLOW)` 打开每个分量，创建、复制、`fchmod`、删除都经这些目录 fd；条目的身份是 `(st_dev, st_ino, st_ctime_ns, 类型)`，取自工具创建或打开它的 fd（删除后同号重建的 inode 带新的 `st_ctime`，不算原条目）；`verify` 在扫描之后再读一次 `snapshot.json`，并对扫描过的每个条目再比较一次身份，扫描期间任一变化即 MODIFIED；符号链接按内核运行时的语义判断（C' 顶层的 `..` 即越界，非目录之后还有分量即悬空）。`make` 新建的目录必须是本用户的、为空且整个模式（含粘滞位；父目录带 set-group-ID 位时继承的这一位除外）等于 `mkdir` 请求的模式去掉 umask，落位后经根目录 fd 核对落位的就是自己的目录；`make` 先在 `.staging` 里实测根目录所在文件系统的 `st_ctime`（实测文件每次 `fchmod` 之前同样核对身份与 `st_nlink == 1`；结果记进 `snapshot.json` 的 `root_filesystem.ctime_probe`），区分不了同号重建的 inode 时拒绝该根（BLOCKED）。同用户进程在核对与随后系统调用之间等窗口里的竞态是 ADR-045 决定 2 ④ 记下的余项。SIGINT/SIGTERM/SIGHUP 让 `delete` 在下一步改动之前停止，记录为 `REFUSED`（尚未改动）或 `PARTIAL`，带确切的 `deleted`、`restored`（已恢复写位的条目）与 `remaining` 计数。`preflight --agent-snapshot <C'>`（或 `HOH_AGENT_SNAPSHOT`）先 `verify`（不是 OK 即退出 3、不写文件），三家与 node 的 probes 及 `probes.agent_snapshot` 块取自 `snapshot.json`，不执行三家 CLI，也不执行、不记录 grok/agy；不能与 `--live` 同用。bundle 测试 `tests/bundle/test_snapshot.py` 只用替身安装树。`probe <C'> <agent> [--out <文件>] -- <参数>`（S2-b2）先 `verify`（不是 OK 即 BLOCKED、退出 3，什么都不执行），在 E-probe 环境里执行 `<C'>/<launcher_relpath> <参数>`，结束后再 `verify`，`--out` 时把 stdout 原样写成该文件并在旁边写 `provenance.json`（快照 id、闭包哈希、`snapshot.json` 的 sha256、相对 C' 的 argv、退出码、只记名字的环境），已存在的文件不覆盖；`tests/fixtures/protocol/_snapshot-probes/codex/0.174.0/exec-resume-help.txt` 由它录制。`observe <C'> [--out <文件>]`（S2-b2，ADR-045 决定 1 的离线 exe/maps 观察）同样先 `verify`，对每家的 `--version` 与 `--help`（codex 为 `exec --help`、`app-server --help`）在 E-probe 环境里各起一次探测：子进程在 `exec` 副本之前 `PTRACE_TRACEME`，工具以 `PTRACE_O_TRACEEXEC|TRACEEXIT|TRACEFORK|TRACEVFORK|TRACECLONE|EXITKILL` 跟随它与它的全部后代，在每次 exec 停住时采样 `/proc/<pid>/exe` 与 `cmdline`、在每次退出停住时（地址空间仍在）采样 `maps` 中带路径且可执行的映射，直到最后一个被跟踪者退出——再短命的进程也不会漏采（轮询采样在负载下会漏掉只活几毫秒的替身），按决定 1 的类别表自上而下取首个命中（K1 快照内、K0 E-probe 目录与 `$XDG_CACHE_HOME/hoh-live`、K3 用户安装、K4a 用户配置、K2 系统、K4b 其余；K0/K3/K4b 为 FAIL，K4a 只记录），并核对实现身份：Claude 为 E1（exe 等于 `<C'>/bin/claude`），JS 启动器为离线 E2（exe 等于 `<C'>/node/bin/node` 且 `realpath(argv[1])` 等于启动器的 realpath），Codex 的 vendored ELF 出现在同一 pid 或子进程上都接受、两处都没有则再做一次、仍没有记 BLOCKED。退出 0 PASS、1 FAIL、3 BLOCKED；`--out` 写完整观察（每个进程、每个映射的类别与 sha256、`claude_tmpdir_objects`）。用户 home 取自口令数据库，不取探测的 HOME。`tests/fixtures/protocol/record_faults.py --agent-snapshot <C'>`（或 `HOH_AGENT_SNAPSHOT`）只录制快照里的副本，见 `tests/fixtures/protocol/README.md`。

**adapter-live 在 C' 上（ADR-045 决定 3、5–7、9；S2-c）：** 正式检查只从候选冻结的环境里取快照：环境文件在 C' 下由 `preflight --agent-snapshot` 写出（带 `probes.agent_snapshot` 块），再冻结候选、经 run_check 运行；没有候选的开发运行用 `HOH_AGENT_SNAPSHOT` 显式指定快照，只算自测。

```bash
python3 tools/agent_snapshot.py verify <C'>
python3 tools/preflight.py --agent-snapshot <C'> --output .hoh-dev/environment-<snapshot_id>.json
python3 tools/candidate.py freeze --spec contracts/requirements.json \
  --environment .hoh-dev/environment-<snapshot_id>.json \
  --test-plan tests/check-plan.json --out .hoh-dev/candidates/<id>.json
python3 tools/run_check.py --check-id adapter-live \
  --candidate-file .hoh-dev/candidates/<id>.json --out .hoh-dev/evidence/<id>/adapter-live
# 开发自测（不是检查证据）：
HOH_AGENT_SNAPSHOT=<C'> HOH_EVIDENCE_DIR=<新建的空目录> bash scripts/product/adapter-live.sh
```

`scripts/product/adapter_live.py bind` 在第一个场景之前、unset `HOH_CANDIDATE_FILE` 之前读候选 → `environment.path` → 冻结环境的 `probes.agent_snapshot`，对其 `path` 跑 `verify`，要求 `snapshot_id`、`closure_sha256`、`snapshot_json_sha256`、真实路径与 `probes.{claude,codex,pi}.path` 全部一致：没有快照（无块、无 `HOH_AGENT_SNAPSHOT`、`NOT_REGISTERED`）或 root → 全部 live 行 BLOCKED、退出 3；`MODIFIED` → `agent_snapshot_modified`、不符 → `agent_snapshot_candidate_mismatch`，全部 live 行 FAIL、退出 1。脚本先 `locate`（不 `verify`）得到快照真实路径与 `<根目录>/.locks/<snapshot_id>.lock`，在 `bind` 的第一次 `verify` 之前以 fd 9 取该锁的 `LOCK_SH`，并持有到最后的 `verify`（场景以 `9>&-` 启动，不继承），在 E-live 里运行场景（PATH 以 `<C'>/bin:<C'>/node/bin` 开头，更新开关关闭，移除继承的 `PI_*`（`PI_CODING_AGENT_DIR` 除外）、`CODEX_MANAGED_*`、`NODE_PATH`、`NODE_OPTIONS`、`LD_PRELOAD`、`LD_LIBRARY_PATH`，`TMPDIR` 是 live 基目录 `${XDG_CACHE_HOME:-$HOME/.cache}/hoh-live` 下检查自有的短目录 `adapter-live.XXXXXX`（与 `--out` 无关，不用系统 `/tmp`）、正常退出时按确切路径删除；中断遇到运行中的场景时先结束其进程组，再保留并点名目录、场景 pgid 与结束方式（DC-LIVE-INTR）。中断后的 drain 截止于 handler 启动后 1.4 s，届时未清空的组及其 pid 必须写到 stderr；正常路径也 drain 遗留组并将该场景判为 FAIL，仍未清空则保留目录且在 post 前非零退出；限制（DC-LIVE-INTR M4）：不在场景进程组内的后代不在本脚本的进程组 drain（`kill -- "-$scenario_pid"` 与按 pgid 的 `/proc/*/stat` 扫描）以及 `run_check` 进程组终止的覆盖之内，包括每个原生 Agent 回合（产品以 `process_group(0)` 让它自成进程组，`crates/hoh-core/src/spawn.rs`）、自行 `setsid` 的 `hoh host`（`crates/hoh-app/src/main.rs`），以及它们再以 `setsid` 或新进程组派生的进程；脚本本身不检测也不终止它们；中断后保留的 E-live `TMPDIR` 仅避免删除它们可能继续写入的目录（`publicstreams` 与 `qa` 两个场景在自身正常收尾时还会按环境标记 `HOH_ATTEMPT_ID` 扫描清理，脚本中断路径与其他场景无此兜底）；`adapter_live.py preflight` 在任何场景之前核对 steer 伴随测试最长的 host socket `<TMPDIR>/m3t09-host-XXXXXX/p/.hoh/host.sock` 不超过 107 字节，超出时全部 live 行 FAIL（`preflight: companion_socket_path_too_long`）、不运行任何场景，S2D-RCA-009），场景子 shell 另以独立的一条 `unset HOH_AGENT_SNAPSHOT_ROOT HOH_AGENT_SNAPSHOT` 移除快照变量（闸门 `agent_environment` 同样剥离这两个名字），并移除其余每个继承的 `HOH_*` 名字（场景只读的 `HOH_LIVE_*` 除外；开发会话的项目根、测量与故障路径等都不进入 live 测试、其内部 host 或它启动的 agent）。`bind` 按一行一个名字把这份名单交给脚本（不含值；名字里的空格或通配符不再被分词或路径展开），场景命令经 `env --unset` 从环境块里去掉它们（不是合法标识符的名字，`unset` 删不掉，仍会留在环境块里）。名字里含换行或 NUL、因而不能作为一条记录传递的，在任何场景之前记 FAIL `preflight: hoh_name_unrepresentable`，不静默放行。`bind` 把移除的名字（不含值）记进 `agent-snapshot.json` 的 `env_removed_hoh`（S2D-RCA-007，S2D0-R-200）。运行前 `scripts/product/live_login_status.py` 对三家各执行一次状态命令，结论仍在内存里按原文计算，`login-status/` 只写入脱敏副本以及该副本与原文各自的 sha256；TEST-014-05 的驱动只读这些记录。Pi 1.8.0 已安装源码（C' `snap-20261205-ac36c23c147a` 内 `pi/releases/1.8.0/node_modules/@earendil-works/pi-coding-agent/schemas/settings.schema.json`）的 `settings.json` schema 为 `additionalProperties: true`，列出的属性含字符串 `defaultProvider`，没有 `apiKey` 或 `apiKeys`；同包 `dist/migrations.js` 的 `migrateAuthToAuthJson` 仍会读该文件里遗留的 `apiKeys` 并迁到 `auth.json`（因此该文件可以带上 schema 之外的任意键，包括遗留的 `apiKeys`）。`pi_provider` 只保留非空的 `defaultProvider` 字符串，其余键的值不进入任何输出或文件。`adapter_live.py post` 再 `verify` 一次（变化 → 全部 live 行 `agent_snapshot_changed` FAIL），按 `version_line` 或 `semver` 核对每条会话的 `cli_version`（不等 → `cli_version_mismatch`），从 doctor 的 `observations` 重算 TEST-006-03 并按 DC-S2-VERDICT 的 (a)–(g) 求值（`doctor/doctor-live-assert.json`），把 TEST-014-05 的 verdict 写成一行，最后先写回已有字节、再经临时文件 `rename` 一次写出 `test-results.jsonl`。每行 detail 以 `verdict=<status>: snapshot=<id>; user_path=claude=…,codex=…,pi=…;` 开头（用户安装的版本只从文件读，从不执行）；两次 `verify`、绑定来源、用户 PATH 观察与移除的变量名写进 `agent-snapshot.json`。退出码：全部 PASS 为 0，任一 FAIL 为 1，否则为 3。`independent-qa`/`independent-review` 的候选带 `agent_snapshot` 块时，`scripts/product/independent.py` 也以同一 PATH 与移除清单启动 `agent_task.py`，并在 `independent-attempts.json` 记录解析到的启动器；启动器不在 `<C'>/bin` 内时不运行，记 `launcher_outside_snapshot`、退出 1。

- **执行内容：** `run_check` 只执行计划中的 argv；`--` 后给出命令时必须与计划完全一致。mode 与 cwd 只能来自计划。
- **环境变量：** 子进程拿到 `HOH_EVIDENCE_DIR`、`HOH_CHECK_ID`、`HOH_CANDIDATE_ID`、`HOH_SPEC_SHA256`、`HOH_CANDIDATE_FILE`、`HOH_CHECK_RECORD_ID`。
- **逐测试结果：** 凡是某条 AC 的场景检查，都要在 `$HOH_EVIDENCE_DIR/test-results.jsonl` 写逐测试结果（`contracts/test-result.schema.json`）；build 检查产出 `hoh-release.tar.gz`；independent-qa/independent-review 产出 `live-sessions.json`、`independent-report.json`、`native-attempt.json` 与 `raw-session.jsonl`；traceability 产出 `test-results.jsonl` 与 `traceability-report.json`。validate_bundle 要求检查计划声明这些产物。
- **产物：** 计划声明的产物缺失时检查失败；证据目录只能追加，不能覆盖。
- **信号：** SIGTERM/SIGHUP/Ctrl-C 时先停止检查进程组（给内层 agent_task 留 15 s 收尾），再写入退出码 130 的执行记录。候选清单必须位于项目内。
- **候选校验：** 冻结清单保存 Git commit/tree、全部已跟踪文件的 hash 和 spec/environment/test plan 的 hash，检查前后都会校验。候选改动、环境清单被改、出现未跟踪源码都会被拒绝。
- **身份规则：** 测试计划必须是已提交的文件。自举工具拒绝子模块和符号链接，候选清单以排他方式写入。正式产品如需支持这些，必须另做显式身份规则和测试。

## 验证检查：traceability 与 independent-*（ADR-027 决定 10、11）

- `scripts/product/traceability.sh <profile>`（经 run_check 运行；现在的 argv 是 v0.1，改成 v1 由 M7-T02 承接）：先运行本检查的自测（tests/bundle 里名称含 `test_NNN_MM` 的测试，只选 profile 中以 traceability 为场景检查的 TEST，结果写进本次的 `test-results.jsonl`；找不到时不写行，该 TEST 为 NOT_RUN）；再在 `.hoh-dev/` 与 `.hoh/evidence/` 下找声明本候选的全部 `execution.json`（不能解析或不合 schema 而字节含本候选 id 的也算，记为损坏），按原则一判定（`scripts/product/traceability.py`：规则表的否决、有序的 outcome、逐成员逐 TEST 的结论、对全部成员量化的 TEST 状态；入库规则 17 要查产品的库，不在其中）；最后写 `traceability-report.json{candidate_id, profile, tests:{id:{check, members, passing, status}}, unsatisfied, invalid}`。退出 0 当且仅当每个范围内 TEST 满足（PASS，或可降级需求上的 DEGRADED）且没有无效成员。policy 取候选跟踪的 `contracts/release-policy.json`，没有就没有 policy；记录与结果行按本仓库受锁的 schema 核对。**release_gate 不读这份报告**（门禁受锁），它的作用是让每个 TEST 的历史（先失败后通过记为 FLAKY、失败来自哪个检查都算）在发布清单汇总之前就可见。与门禁的逐项差异见 ADR-027 原则一的差异表，tests/bundle/test_traceability.py 各有用例。
- `scripts/product/independent.sh <qa|reviewer> <profile>`：上下文由候选与原则一的判定（`judgement.json`：全部成员、否决原因、outcome、各 TEST 的状态）生成，按 `resources/prompts/<role>.md` 渲染为 `prompt.md`；经 `tools/agent_task.py --report-out` 依次运行全新的原生会话（qa：pi、claude；reviewer：codex、codex `--model gpt-6.1-sol`、claude），写出报告即停（含 FAIL、UNKNOWN，不换 Agent 找 PASS），没写出报告才换下一个。写出报告的那次的报告、attempt 记录与原始流复制为 `independent-report.json`、`native-attempt.json`、`raw-session.jsonl`，并核对与报告引用的 sha256 一致；`live-sessions.json` 由 agent_task 写。每次尝试都列在 `independent-attempts.json`。每次尝试的 `--timeout` 是计划的 `timeout_seconds` 减 run_check 的 15 s 宽限再减已用时间；run_check 不把 `--timeout` 的覆盖值传给检查，覆盖得更短时由 run_check 在它自己的截止时间终止整个检查（记录为超时，M2T10R-153）。会话的笔记、实验输出与经 run_check 运行的检查（`--out`）写到记录目录旁的 `<记录目录>-observations/`，不在记录目录之内，否则嵌套的执行记录会与本检查的记录目录重叠而被否决（M2T10R-52）。judgement 按本检查自己的 id 判定，较早的 traceability 运行照常计入（M2T10R-51）。退出 0 当且仅当报告为 PASS 且没有 critical/high；3（BLOCKED）当且仅当每个 Agent 都试过、都没写出报告、且每次都可归为外部阻塞：agent_task 在 CLI 启动前结束（127、78、64），或该 CLI 的错误输出含已记录的鉴权、配额、容量失败（取自已安装构建：codex-cli 0.166.0 与 Claude Code 2.1.319 的二进制、Pi 1.5.0 的 pi-ai 包，Codex 的容量失败另见本项目的 attempt 记录；CLI 升级后若措辞变了，需更新 `scripts/product/independent.py` 的 BLOCKS）；其余为 1。CI 没有认证，只运行带假 CLI 的套件测试（tests/bundle/test_independent.py，在临时 ROOT 里，从不写真实的 `.hoh-dev/`）；假 Agent 的结果永不报为 live。
- **原因码的命名空间（ADR-027 决定 8）：** `valid` 的原因（如 SOURCE_CHANGED、INSUFFICIENT）是 `evidence.recorded` 与 `integrity_violation` 载荷里 `reasons` 字段的字符串，随事件经 `/v1/events` 原样发出，事件种类就是它们的命名空间；它们不进以 ReasonCode 为类型的字段，所以不需要 CR（REQ-052 决定 3 与 ADR-022 的 PROMPT_UNAVAILABLE 是同样的先例）。
- **受锁写者的残留（ADR-027 规则 9）：** run_check 用墙钟记起止、单调钟记时长。主机挂起或墙钟前跳使两者不符时，该记录只是不完整、无结论，同一候选上重跑可以补上；但墙钟回拨超过运行时长会使记下的区间倒置，按 INTERVAL_INVALID 否决，traceability 中该成员使整份报告不满足（产品的检查驱动以开始的墙钟加单调耗时作结束时间，区间不会倒置）。门禁的时长容差 max(5 s, 1%) 之内的挂起照样被接受。

## 最终 Manifest 与门禁

按 `contracts/release.schema.json` 汇总以下内容：profile、profile 要求的全部检查、范围内每条 AC 的观察记录、两个独立会话报告（引用原生 attempt 记录）、soak 时间线（v1）、发布物与 CandidateManifest。每条 AC 观察都要引用其场景指定的检查，并以该检查的输出作为原始证据。不能把同一句“通过”复制给所有 AC。

```bash
python3 tools/release_gate.py --manifest .hoh-dev/release/manifest.json
```

门禁规则见 docs/10。**它不理解任意软件的全部语义，也不能防止拥有整个 VM 写权限的执行者刻意伪造所有材料。** 独立 QA/Reviewer 仍必须审查真实执行情况和需求覆盖度。

## 基线、CR 与生成视图

- `tools/baseline.py verify`：核对基线锁和 CR 记录（`docs/cr/`；必须包含 `ID：`、`状态：APPROVED`、`批准人：` 三行）。
- `tools/baseline.py relock --cr docs/cr/CR-00N-….md [--baseline-id …] [--add <新契约文件>] [--drop <非门禁文件>]`：为已批准的 CR 生成新的基线修订；CR 尚未提交时可用 `--amend` 重新计算。
- `tools/gen_spec_views.py`：由契约生成 `docs/02-functional-spec.md` 与 `docs/18-traceability.md`。`validate_bundle` 发现视图过期就会失败。
- `tools/bundle_manifest.py [--check]`：为启动包发布生成或核对 `BUNDLE-MANIFEST.json`。它经 `git ls-files -z --cached --others --exclude-standard` 枚举仓库中除清单自身外的全部已跟踪与未忽略的普通文件，结合 `KIT_VERSION` 与 `contracts/baseline-lock.json`（`baseline_id`、`revision`）记录各文件的字节数与 SHA-256；默认重写 `BUNDLE-MANIFEST.json`（退出 0），带 `--check` 时与磁盘现存文件逐字节比对（一致退出 0，不一致或缺失向 stderr 报错并退出 1）。开发期间以 Git 历史为审计轨迹，不需日常重生成（`validate_bundle` 不校验该文件），只在发布启动包、`KIT_VERSION` 变更时运行。

## 开发与测试基础设施

- `scripts/dev/test-infra.sh [--dry-run]`：安装 strace、sqlite3、测试用 sshd（`scripts/dev/extract-test-sshd.sh` 下载发行版 openssh-server 包并解压到 `.hoh-dev/tools/openssh-server/<版本>/`，只安装其库依赖，不作为系统包安装，因此不会创建系统 sshd 配置，也不会启用或启动 ssh.socket/ssh.service；下载或解压失败、被中断时不留临时文件；唯一会动的系统 SSH 文件是旧版脚本写过、带标记行的 `/etc/ssh/sshd_config.d/50-hoh-test-loopback.conf`，只删除它，不重启任何服务）、qemu/KVM 与 cloud-image-utils、Chromium 的 Playwright 系统依赖、cargo-deny，并把开发用户加入 kvm 组、启用 linger；结果写入 `.hoh-dev/test-infra.json`。幂等，可重跑。
  SSH 测试（REQ-015/REQ-061）按 `.hoh-dev/test-infra.json` 的 `test_sshd` 路径自行启动 sshd：临时目录里生成主机密钥与用户密钥，配置至少包含 `ListenAddress 127.0.0.1`、空闲端口、`HostKey`、`PidFile`、`AuthorizedKeysFile`（临时文件）、`PasswordAuthentication no`、`KbdInteractiveAuthentication no`、`UsePAM no`、`StrictModes no`；包里有哪个辅助程序就加哪个配置项：`sshd_session` 非 null（OpenSSH ≥ 9.8）时加 `SshdSessionPath`，`sshd_auth` 非 null（≥ 10.0）时加 `SshdAuthPath`，指向解压目录。Ubuntu 24.04 的 9.6p1 包只有 sshd，两项都不加；Ubuntu 26.04 的 10.2p1 两项都要加；用 `sshd -D -e -f <配置>` 前台运行，测试结束时终止并删除临时目录。
- `scripts/dev/session-context.sh`：Claude Code 的 SessionStart 钩子（`.claude/settings.json`），在会话启动、恢复或压缩后打印分支、未提交改动、运行中任务与 PROGRESS 的下一步，以及上次会话以来新记下的告警（最新 5 条，更早的只报条数）；委派会话（按上面的规则）不输出，保持审查独立。
- `scripts/dev/session-alert.sh`（逻辑在 `session_alert.py`）：Claude Code 的 StopFailure 与 SessionEnd 钩子，三种结束分开处理：一轮正常结束（Stop）不挂钩子、不记录；一轮因 API 错误（限流、过载、认证或额度、服务端错误等）结束（StopFailure）记录并发一条桌面通知（OSC 9）；会话结束（SessionEnd，带 reason）只记录。StopFailure 只在交互会话中可靠：`claude -p` 不等待这个钩子就退出（Claude Code 2.1.318 实测），所以无界面会话的 API 失败只留下 SessionEnd 记录，失败原因看该会话自己的输出。记录追加到 `.hoh-dev/session-alerts.jsonl`（不入库），含事件字段与恢复点（运行中的任务、分支与提交、最新证据、仍在运行的最新 10 个检查/委派会话/变异测试、PROGRESS 的下一步）；事件本身总会记下，恢复点中取不到的一项记为 `unavailable: <原因>`，通知不依赖记录写入。它只记录与提醒，不重试、不自动继续，也不是持续执行机制：瞬时 API 错误由 Claude Code 自己有限重试并退避（`CLAUDE_CODE_MAX_RETRIES`，默认 10 次），认证与额度问题需要人处理；下次会话启动时由 `session-context.sh` 显示。委派会话不记录。
- `deny.toml`：依赖许可、来源与禁用规则；static 检查离线运行 `cargo deny check licenses bans sources`，CI 另外检查 RustSec 公告。
- AC-062-05（SQL 写语句与 rusqlite 写调用只出现在 Persistence 白名单路径 `crates/hoh-core/src/persistence/`）由编译器强制、由 static 检查核验。被检查的是候选的源码与构建配置：persistence 以外的 Rust 代码不能调用打开数据库、执行 SQL、单步执行语句或改变事务结束方式的 rusqlite 方法，其字面量不提及 sqlite、不含 SQL 写语句；候选中其余提及 SQLite 或含 SQL 写语句的文件必须列在白名单配置 `scripts/product/persistence-whitelist.json` 中；persistence 不向外交出任何 SQLite 对象（它自己准备并交出的结果迭代器经 `Iterator::next` 迭代，无法区分）。①`clippy.toml` 的 `disallowed-methods` 列出 rusqlite 中所有打开数据库、执行 SQL、单步执行语句、改变事务结束方式的方法，以及 rusqlite 结果所实现的迭代 trait 的全部方法（含 `count`、`nth` 等默认方法；这些 trait 在依赖图里只有 rusqlite 使用），只有 persistence 以 `#![allow(clippy::disallowed_methods)]` 放行；clippy 以类型信息解析调用，无论值经别名、重导出、泛型、闭包、trait、宏还是 glob 导入得到。②lint 级别：每个 workspace 成员的每个 target 根文件（按 `cargo metadata`，无论位于何处）在开头的 inner 属性里（只有这些作用于整个 crate；inline 模块里的只作用于该模块）带 `#![forbid(unsafe_code)]`（堵住经 SQLite C 接口的路）与 `#![forbid(clippy::disallowed_methods)]`；hoh-core 的库根带 `#![forbid(unsafe_code)]`，只含模块声明（除 `persistence` 外每个都带 `#[forbid(clippy::disallowed_methods)]`）和 VERSION 常量；workspace 不含构建脚本（它可以经 `cargo:rustc-env` 给自己的 crate 换一份 clippy 配置）；成员不声明 Cargo 特性（`cfg(feature)` 无从隐藏代码，也不能经特性开启依赖的新 API）。唯一例外（CR-045，状态 DRAFT，批准人 project owner (pending)）：白名单 `feature_allow` 只接受 `hoh-app` 的一个特性 `tui-acceptance = []`（值列表为空，不在 `default` 中，不启用任何依赖特性，也不启用其他特性）。任何成员的依赖项（普通、dev 或 build；`packages[].dependencies[]`）只要名字是 `hoh-app` 且 `features` 列表非空，就是 `features` 命中；任何成员任何 target 上的 `required-features` 也是 `features` 命中，没有例外（CR-057：integration 检查跑 `cargo test --workspace --test '*'`，只要有测试 target 带 `required-features`，cargo 就拒绝这个通配；正式矩阵测试 crate 改用 crate 级 `#![cfg(feature = "tui-acceptance")]`，不带该特性时是空 crate）。源码在 `split_rust`（注释与字面量去掉，raw identifier 读成普通名字）之后按标识符失败即命中：成员目录下任何 `.rs` 文件里、`crates/hoh-app/tests/` 之外的每一个 `feature` 标识符都是 `tui-acceptance-cfg` 命中（没有其他特性，别处的 `feature` cfg 要么是死代码，要么是这个特性的另一种写法）；该测试目录内的每一个 `feature` 标识符必须落在一个属性里，该属性去掉字符串字面量之外的空白后（字面量按源码原文比较，CR045-103、CR-059）恰好是 `#[cfg(feature="tui-acceptance")]` 或 `#![cfg(feature="tui-acceptance")]`（仅普通字符串字面量）。`cfg_attr`、`cfg!`、`any`/`all`/`not`、转义、raw 字符串和宏参数都是命中。对源码文本这是完备的，因为 cfg 文法把 `feature` 读成标识符 token（ConfigurationOption 的 IDENTIFIER）；依赖的过程宏在展开后才发出的 cfg 看不到（M2T01R-53）。因此产品源码不能用该特性做条件编译。static 仍以 dev 与 release 两个 profile 运行不含该特性的工作区 clippy（`cfg(debug_assertions)` 只在其一编译），并在其后对 `hoh-app` 追加 `--features tui-acceptance` 的 dev 与 release 两次 clippy（`-D warnings`），特性背后的测试代码也被 lint；target 根文件不得位于成员目录之外（否则编译却不被读取），产品 target（lib/bin/proc-macro）的根必须在成员的 src/ 下（模块文件只能在根目录之下解析，够不到 tests/）；不得有不属于 workspace 的 path 依赖；只允许 dev 与 release 两个 profile，且不设置 `panic`（`cfg(panic)` 会只在某个 profile 编译），这两个 profile 及其 `package.<spec>`、`build-override` 子表也不设置 `debug-assertions`（否则 `cfg(debug_assertions)` 的代码会进入 release 构建，或两次 clippy 都编译不到，CR046I-502、CR-059）；persistence 内不定义宏；产品源码不出现以 `clippy` 为条件、或条件取自宏参数（`cfg($x)`）的 cfg；`cargo metadata --format-version 1 --locked --all-features` 仍解析依赖特性，因此 `tui-acceptance` 在依赖检查里处于启用状态；它的值列表为空时不打开新的依赖特性，列表一旦非空，同一条 metadata 看得到。`forbid` 使编译器拒绝其后任何对该 lint 的 allow，无论写法（raw identifier、`cfg_attr`）还是由宏生成。③`scripts/product/static.sh` 清除环境中的 rustflags、编译器与包装（空的包装变量覆盖任何配置中的包装），以 `CLIPPY_CONF_DIR` 指定仓库 clippy.toml，以 `-D warnings` 运行工作区 clippy（dev 与 release，不含 `tui-acceptance`），再按 CR-045 对 `hoh-app` 以 `--features tui-acceptance` 各跑一次 dev 与 release（配置中无法解析的条目判失败），再以 `--cfg hoh_clippy_canary` 编译 `crates/hoh-core/src/clippy_canary.rs`：它在 persistence 外调用 63 个代表性被禁方法（含 CR-044 的 Blob 方法和 CR-047 的 `trace_v2`、`trace::log`），必须恰好全部被拒绝且无其他错误——这证明 hoh-core 库在检查运行的环境里 lint 生效，其余 target 由②的 forbid 与④的配置检查保证。④`scripts/product/persistence_scan.py`：依赖按 `cargo metadata` 的包身份检查（除 hoh-core 外任何成员都不得经普通或构建依赖引入 SQLite 包，hoh-core 只作普通依赖，dev 依赖允许并列出，rusqlite 特性不得超出已知集合；CR-047 把 `trace` 加入已知集合，它只增加 `Connection::trace_v2`、`trace::log`、unsafe 的 `trace::config_log` 和 trace 事件类型，三个函数都列在 clippy.toml 中；除 debug 专用的 getRun 语句观察器 `crates/hoh-core/src/persistence/get_run_trace.rs` 与金丝雀外，任何 .rs 文件（含测试代码）出现这些名字、`rusqlite::trace` 路径、`trace::log`、同时含 rusqlite 与 trace 的 `use`，或改名的 rusqlite（`rusqlite as`），都是 `trace-boundary` 命中；观察器开头恰好是 `#![cfg(debug_assertions)]` 与 `#![deny(clippy::disallowed_methods)]`，只在唯一一条 `trace_v2` 语句上放行该 lint，只导入 std、`rusqlite::{Connection, Error}` 与 trace 事件类型，不经 `super`/`crate` 触及本 crate，`Connection` 只作为一个 `&mut Connection` 参数出现，且在函数体里只作为那次 `trace_v2` 调用的接收者出现一次，别名、pragma 或其他方法调用都是命中）；clippy.toml 含全部必需条目且无 `allow-invalid`、无其他 clippy 配置；Cargo `[lints]` 表（`-` 按 `_`）不放行该 lint；仓库、其各级父目录与 `$CARGO_HOME` 的 cargo 配置不设置 rustflags、编译器或包装、`[env]`、`[unstable]` 或检查所用命令的别名；成员目录下除构建输出外的全部 .rs 文件（含 tests/examples/benches）在 persistence 以外不以 allow/expect 放行该 lint 或包含它的组（去空白、raw identifier 规范化后比对），且不用 `#[path = …]`（含 `cfg_attr`）与 `include!`；②的根文件结构；persistence 以外的非测试源码（测试代码：成员自身 tests/、benches/、examples/ 目录下且该目录中没有产品 target 根的文件）中，字符串字面量、以 `include_str!`/`include_bytes!` 嵌入的文件内容（这两个宏不得被重命名导入）以及字面量所指向的仓库文件（例如被运行的脚本）都不得提及 sqlite（不以子进程运行 SQLite 命令行或其他解释器的 sqlite 模块），纵深防御地也不得含 SQL 写语句；例外（CR-019）：字面量所指的文件若列在白名单的 `read_as_data` 中（写明理由）、是 JSON 或 Markdown 且不含 SQL 写语句，即产品按数据读取、正文提到 SQLite 的文件（如冻结读取的规格），不算命中，列出的脚本与含写语句的文件照旧命中；例外（CR-034）：产品代码以 `include_str!`/`include_bytes!` 嵌入并以字面量指向的 resources/ 下 Markdown 文件（内置提示词与 Skill，正文提到 SQLite），若列在白名单的 `embedded_markdown` 中（写明理由）、按其自身路径识别（所写路径不经任何符号链接到达该文件，它是仓库内的普通、不可执行文件）且不含 SQL 写语句，不算命中；`embedded_markdown` 的每个条目逐项核对，无理由、不是 resources/ 下的 Markdown、不是这样的普通文件、可执行、含 SQL 写语句或根本不提 SQLite（无需条目）的条目本身即命中，未列出的文件、脚本与仓库外的路径照旧命中；web 依赖检查；persistence 模块（含测试代码）的字面量与 `concat!` 拼接段中，以绑定参数为模式的 `LIKE`/`GLOB`（运算符的右操作数，或 `like()`/`glob()` 的第一个参数）与 `IN` 后直接跟绑定参数都是 `bound-pattern` 命中：每个连接都开启 QPSG，它的前提是没有语句的计划取决于绑定值（M4T03S5-954、CR-059）。⑤白名单（AC-062-05 的白名单配置）：候选中的其余每个文件（git 下为已跟踪及未被忽略的未跟踪文件；被忽略的文件不属于任何候选；不在 git 下时为全部文件，根之下名为 `.git` 的目录也照常读取，SCANGIT-101、CR-059），无论位于何处、产品代码以何种方式到达它（拼接路径、`python3 -m`、驱动脚本再导入、嵌入的驱动），只要提及 SQLite 或含 SQL 写语句就必须在白名单中逐个列出并写明理由；docs/ 与 reports/ 下的 Markdown 是说明文字，无需列出；白名单只列需要的文件（存在、不在 persistence 内、不是成员的 Rust 源码、仍然提及 SQLite），否则本身即命中。候选中不得有符号链接（链接进产品模块的测试文件会被当作测试代码），`include_str!`/`include_bytes!` 不得引用仓库之外的文件；cargo 配置中的 profile 与 Cargo.toml 同样只允许 dev/release 且不设 `panic` 与 `debug-assertions`，也不得移动构建输出（`build.target-dir`；哪些文件属于候选只由 git 的忽略规则决定），static.sh 清除环境中的 `CARGO_PROFILE_*`；成员目录下的 Rust 源码同样取候选文件集合；白名单每个条目必须写明理由；不在宏调用之内的 doc 属性（`#[doc = …]`，即 `///` 写出的内容，含 `cfg_attr` 中的）的值是文档，其中的字面量、嵌入的文件与所指的文件都不按④检查，宏调用之内的同形写法（包括其中的 `///` 文档注释）是宏的输入，照常检查；宏名按 Rust 标识符识别（含 raw 标识符与关键字、任何 XID 标识符；`r#macro_rules!(…)` 是调用而非定义）；`macro_rules!` 定义写出的 doc 属性是所生成条目的文档；恰为 `#[cfg(test)]` 且不在宏调用之内的内联模块（模块名可为 raw 或任何 XID 标识符）与 tests/ 一样按测试代码处理，不做字面量、嵌入与所指文件检查；模块文件（`#[cfg(test)] mod tests;`）不享有这一豁免，按产品规则检查——persistence 以外需要 SQLite 文本的单元测试应放在 tests/ 或内联测试模块中；cargo 配置不得 `include` 其他配置。命中数为 0、扫描文件数大于 0 且金丝雀合格才 PASS；在 run_check 下把 TEST-062-05 的结果追加到 `test-results.jsonl`。
- 进程启动点与客户端边界（docs/adr/ADR-031.md 设计修正 2 的 E，及其“实现审查第 2 轮之后的更正”）由 static 检查的 `scripts/product/spawn_scan.py` 核验。边界由 cargo 强制：客户端在 crate `hoh-client` 里，它的正常（与 build）依赖闭包里没有 host 的 crate `hoh-app`，扫描用 `cargo metadata` 断言这一点（dev-dependency 只属测试）；客户端代码因此在编译期就无法引用 host、verify、gate、compat，扫描不再解析源码文本。其余照旧按类型解析：以一份只供本扫描用的 clippy 配置（`disallowed-methods` 列出 `Command::spawn`、`output`、`status`、`CommandExt::exec`、`pre_exec`、nix 的 `fork`、`exec*`、`daemon`、`posix_spawn*`、`spawn-sites.json` 的仅 host 函数与 stderr 函数，以及 `std::io::stderr`、`rustix::stdio::stderr`、`rustix::stdio::dup2_stderr`；`disallowed-macros` 列出 `eprint!`、`eprintln!`、`dbg!`；`disallowed-types` 列出 `hoh_core::spawn::Direct`）对各成员的库与二进制在 dev 与 release 两个配置下各跑一次 clippy（`--cap-lints warn`，并以 `--force-warn` 强制这三个 lint，任何 `allow`——包括 persistence 为 SQLite 设的那个——都藏不住一处，CLT-1450；独立的 target 目录），找出每一处。tokio 的 `process` 启动（`tokio::process::Command::spawn`、`output`、`status`）同样列入；今天没有成员打开这个 feature，路径解析不到时不算配置问题，一旦打开，每个用处都要列出（CLT-1454）。`hoh-client` 的根 `forbid` 这三个 lint，客户端代码不能 `allow` 它们（CLT-1452）。每个启动点按（文件，条目）在 `spawn-sites.json` 写明次数、归属（`spawner`、`gate`、`host-only`、`entry`、`test-seam`）与理由；客户端文件中除闸门外不得有启动点或仅 host 函数的调用；客户端、入口与库文件中每一处直接写 stderr 须列在 `stderr_sites`；`crates/*/src` 下每个 `.rs` 文件恰好属于一类（客户端、仅 host、入口、库）。它是类型系统之外的补充检查：库代码的 `Spawner` 参数没有默认值，`Helper::spawn` 只在 spawn 模块内可见，闸门只由信号状态创建。

  范围与限制：这是对候选源码与构建配置的静态检查，防的是普通开发与意外造成的违规。只在运行时才存在的程序、脚本或 SQL（由片段拼接、取自环境变量或候选之外文件的名称与文本），以及由宏生成的条件编译属性（M2T01R-53/54），不在任何源码扫描能判定的范围内；产品代码把白名单中的开发文件（kit 测试或工具）当作运行时组件使用（M2T01R-57）同样如此；写这样的代码属于有意规避，与 docs/21 对校验 hash 的定位一致（“防意外漂移，不宣称能防拥有全部文件写权限的恶意改写”），由代码审查发现。对编译器、cargo 或 clippy 本身的替换（如 PATH 中的假 `cargo-clippy`）同样不在其内。所有者 2026-11-06 确认了这一原则（2026-11-04 提出的待决项中的选项 A：静态检查只防普通与意外的违规，有意规避交由代码审查；另一选项是按对抗性威胁模型继续封堵），该待决项就此关闭：静态检查负责普通开发错误和意外违规，有意规避由独立代码审查补充；不能仅因复现使用了人工构造的输入，就把真实缺陷归入有意规避。上文列出的具体归类是开发时的判断，不是所有者逐条认可的结论。
- **发布构建机器码比对（FLK3639-R-302）**：以 `objdump -dr` 比对发布构建机器码以作证据时，反汇编清单为空（空输出）视为比对失败，绝不得判作“相等”。

## 仓库设置（GitHub）

所有者 2026-11-06 要求并经 REST API 设置（`repos/<owner>/hoh/branches/main/protection`）：

- `main` 只接受 PR 合并，必需检查为 CI 的 `bundle (3.11)`、`bundle (3.12)`、`bundle (3.13)`、`bundle (3.14)` 与 `product`，全部通过才能合并。
- `product` 是聚合作业，`needs` 六个分片：`product-static`、`product-app`、`product-app-listed`、`product-client`、`product-core`、`product-agents`，全部成功才通过。分支保护的必需检查名仍是 `bundle (3.11)`、`bundle (3.12)`、`bundle (3.13)`、`bundle (3.14)` 与 `product`，不把分片名加进保护规则。`product-app` 与 `product-app-listed` 分担原先一条工作区测试（CI-APP-SHARD，REQ-062）：名单只写在 `scripts/dev/ci_app_shard.py`，由 `product-app-listed` 运行；`product-app` 用 `cargo metadata` 计算其余目标（库、二进制、`test = true` 的 example、其余集成测试，以及以后新增的成员或测试文件），文档测试在同一步里另起一条 `cargo test --doc`。两条都保持 `--workspace` 和同一组 `--exclude`，不用 `-p hoh-app --test X`，因为被排除成员的 dev-dependency 仍会在 `--workspace --exclude` 下参与特性合一。`db_faults --ignored` 只在 `product-app`。两个作业的时限仍是 100 分钟作业、80 分钟测试步骤。`product-core` 与 `product-agents` 拆分自原先的 `product-core-agents`（CI-CORE-SHARD，REQ-062）：`product-core` 运行 `cargo test -p hoh-core --locked --no-fail-fast` 与故障矩阵第 7 项自测，`product-agents` 运行 `cargo test -p hoh-agents -p hoh-terminal-width --locked --no-fail-fast`，两个作业各自保留原有的检出与环境准备以及 55 分钟作业、40 分钟测试步骤时限（故障矩阵自测保持 10 分钟、仅在 `product-core`）。
- 不要求 PR 分支与 main 同步（非 strict）：任务分支不必为此反复变基和强推。
- 要求线性历史（与 `gh pr merge --rebase` 一致），禁止强推和删除 `main`，管理员同样受约束。
- 不要求人工 approve：单人仓库里作者不能批准自己的 PR；独立审查由项目流程中的独立会话完成并记入 `reports/reviews/`，合并条件仍是 CI 全绿且审查无 critical/high。
- 仓库设置 `delete_branch_on_merge=true`：PR 合并后远端分支自动删除；本地分支与 worktree 由开发会话在确认补丁已进入 main 后自行清理。

## 产品中的验证派发（ADR-028）

M2-T16 起，产品自己完成“开发者完成 → 冻结 → QA 与 Review 并行验证 → 轮次关闭”的循环（ADR-028）。下列事实与余项供运维与后续任务参考：

- **环境描述** `.hoh/environment.json`：HoH 在冻结前写入（被 git 忽略），字段为 `schema_version`、`hoh{version, commit}`（commit 取构建时的 `HOH_BUILD_COMMIT`，未设为 `unknown`）、`os{sysname, machine}`、`tools{git}`（`git --version` 的输出）。键有序、不含时间与随机值，内容不变就不重写，所以 host 重启不改变它的摘要（ADR-027 决定 4）。
- **冻结的输入**：在 M3-T02 给出规格的文件位置之前，冻结按项目布局约定取 `contracts/requirements.json` 与 `tests/check-plan.json`（CR-018）。
- **开发者自测**：写在 `.hoh/self-tests/<attempt>/`（`/` 写作 `%2F`，写者的身份头给出），TaskResult.evidence 只接受这里的项目相对路径；内容摘要相符的存为对象（`self_test` 种类），在验证者的 Prompt 里只取前 8 KiB，标为 diagnostic。
- **代码类来源**：验证者与返工的 Developer 收到候选相对基准改动的文件（基准为本轮源 Task 最早的写者 Attempt 启动时的 HEAD），按路径排序至多 50 个，每个至多 64 KiB 且为 UTF-8，否则只列路径。
- **重新验证上限** `REVERIFY_LIMIT = 2`（常量，只经 CR 修改）：同一来源在同一候选上再验证（验证 Task 的 FAILED/BLOCKED/INCOMPLETE 结果、无结论的轮次）按链的首轮计数，验证者篡改使候选 INVALID 后的再冻结按源 Task 计数；超过 2 次即交决策（NEED_DECISION）。
- **补记与启动**：每个 tick 先补记候选的待入库检查记录；永久错误（事实损坏、记录不属于该候选、记录仍在而对象丢失）立即判定，暂时错误连续至少 3 次且跨至少 10 分钟才判定；判定时 VERIFYING 的候选置 STALE（`candidate.stale{evidence_unrecoverable}`）并写 `integrity_violation`。host 启动时对每个有记录目录的候选补记一次，失败唤醒 Commander 并暂停派发它的验证 Task，直到一次补记成功；没有活 Attempt 的运行目录与请求目录在启动时删除。
- **请求桥**：验证者的 `run-check` 与 `ask` 是它 attempt 目录里的 POSIX sh 助手，请求写在 `.hoh/attempts/<attempt>/requests/`，每个 Attempt 至多 64 条；不是 `hoh` 子命令（CONTRACT 第 3 条）；请求目录不在了（Attempt 已结束）时助手以 2 退出，不重建目录（M2T18R-54）。
- **余项**：
  - 验证者在自己的 `run-check` 进行中改写运行目录，会被记成该检查的 SOURCE_CHANGED，按开发者的失败项返工；有界：同一指纹第 4 次升级为决策（M2T16D-1057）。
  - 运行目录是候选的 checkout，被测仓库自带的 Agent 指令文件（如 `AGENTS.md`、`CLAUDE.md`）会被验证 Agent 读到；请求目录与助手在项目的 `.hoh/` 下，所以 Agent 能从它们的路径得知项目根（M2T16D-363）。
  - Commander 不另建修复任务是角色契约层面的约束（commander.md）：PlanProposal 没有与 Issue 关联的字段，无法机械拦截；唤醒摘要把改写请求的 Issue 标为“轮次关闭后由 Runtime 返工”。
  - 角色间的 query/steer 路由属于 M3-T04；在那之前验证者的其他问题得到 deferred 回应并记 `request.deferred`。
  - 取消路径结束验证 Attempt 时不再核对它的运行目录（目录随之后的 tick 删除）：取消只发生在正在取消的 Run 上，它的轮次以 superseded 关闭，候选的结论已无意义（M2T16R-54）。
  - reconcile 结束的验证 Attempt 没有最后一条助手消息，COMPLETED 的结果会被纠正一次（M2T16R-60）。
- **验收投影与报告（ADR-029，M2-T18）**：
  - 只追加：`acceptance_results` 与 `evidence` 由写者连接的 TEMP 触发器（含 `recursive_triggers`）拒绝改写与删除，`persistence_scan.py` 的检查 7 只在 `append_only_allow` 列出的文件、函数与语句处放行。
  - 报告入库：`independent_reports` 的 CURRENT/STALE/REJECTED；REJECTED 的验证 Task 置 BLOCKED（NEED_DECISION），解除归 M2-T13；STALE 在冻结与每个对账时翻转。
  - Issue：报告的 finding 与失败关闭的 AC 失败项各登记 Issue；RESOLVED/REOPENED 由观察事实、验收行与否决的状态函数求出，在每个相关写事务里物化，做判定的读者（汇合、快照、`/issues`、发布导出）直接求值。
  - 余项：没有 finding 的 FAIL 报告不另开 finding Issue（它的 AC 失败另有验收失败 Issue）；被接受 Task 的 low/medium Issue 保持 OPEN，列入发布说明；finding 的 evidence 只是引用（运行目录随 Attempt 删除）；RESOLVED 依赖验证者在 TaskResult.issues 写确认条目，没有确认的 critical/high 使轮次不可通过；TEST-053-05：默认 profile 下 adapter-live.sh 的复核要求默认绑定与覆盖每个绑定 Agent 的原生会话；在 `HOH_LIVE_PROFILE=v0.1` 下遵守协议的替身能得 PASS，只由发布审查在各 Agent 的会话存储里核对原生会话 id 挡住（ADR-029 实施中的更正 7，M2T18R-55；在测试内核对原生存储是后续改进）。
  - 只追加的扫描（检查 7）覆盖 SQLite 常见的写法；引号内含双写引号的标识符（如别名 `"e""x"`）仍可漏过扫描，由写者连接的 TEMP 触发器拒绝（M2T18R-300，延后）。
  - 运行目录的位置：HoH 的状态与验证者的运行目录（XDG 状态目录下）不得位于系统临时目录（TMPDIR）之下：有的 Agent 插件（pi 的 pi-lens）在临时目录下的工作目录里写自己的状态，验证者的运行目录核对会把它判为改动并否决候选（ADR-029 实施中的更正 8）。

## 产品中的能力匹配与兼容闸门（ADR-030）

M2-T15 起，产品按探测与兼容套件为职位选 Agent，缺员时等待并自行恢复，并在启动 Agent 之前核对它的版本。用户可见的恢复动作见 docs/12“异常解释”，适配器、套件与闸门见 docs/13。下列事实与余项供运维与后续任务参考：

- **兼容清单** `.hoh/compat-manifest.json` 只由 host 写（套件结束时原子替换本 Agent 一项），doctor 只读；产品没有运行套件的命令，host 在写租约空闲时自动运行。`suite.fixture_set_sha256` 是本构建的套件集摘要，所以每次 HoH 升级每个 Agent 都重跑一次套件。
- **套件定义表的维护**（ADR-030“实施中的更正”）：定义摘要不用构建脚本（AC-062-05 的检查不允许），由 `crates/hoh-agents/src/compat/definition.rs` 以逐个字面路径的 `include_bytes!` 列出本 crate `src/**` 中嵌入 fixture 以外的文件、Cargo.toml 与帧注册表，嵌入 fixture 列在 `compat/fixtures.rs`，工作区 Cargo.lock 以 `src/compat/definition/cargo-lock.sha256` 计入。`crates/hoh-agents/tests/compat_definition.rs` 在 `src/` 下有未列出的文件、列出的内容与磁盘不同、或锁摘要不是当前 Cargo.lock 的时失败：给 hoh-agents 加源文件或更新依赖时同时更新这张表，锁摘要在工作区根目录以 `sha256sum Cargo.lock | cut -d' ' -f1 > crates/hoh-agents/src/compat/definition/cargo-lock.sha256` 刷新。
- **离线判不了的**：套件的 PASS 只依据被测二进制可离线核对的事实，清单以 `live` 用例 NOT_RUN 标明；新版本在真实 turn 中的响应帧、claude 的 stdin 提示词与 pi 的 RPC 命令由 adapter-live 检查与 soak 的实跑记录（REQ-027 决定 2）。
- **所有者接受的余项**（ADR-030 决定 9；批准人：所有者，R1、R2 于 2026-11-13，R3 于 2026-11-14）。对外表述为“除 R1、R2、R3 之外，新 Attempt 不使用未验证的版本”。
  - R1（E1、E2 都有；执行计划 E1、E2 见 docs/13“检查的启动闸门”）：从闸门算完哈希到内核执行该文件（E1）或解释器打开脚本（E2）之间，有进程以写方式打开同一个 inode 就地改写。安装新版本（新文件再 rename、新的版本目录、删除重建、链接改指）不会造成 R1。
  - R2（只 E2）：解释器在闸门核对之后按路径读脚本，这期间路径被换成别的文件；脚本之后按路径加载的包内其他文件与解释器本身不在身份里，只改它们不算版本变化。pi 的升级装入新的版本目录，只在有人就地改动已安装的版本目录时遇到；npm 安装的 claude 在 `npm i -g` 原地换包目录且与 node 启动重叠时遇到。
  - R3：Agent 启动之后按路径执行的自身或包内辅助程序（codex 的 `apply_patch`、沙箱与 `rg` 等辅助程序，claude 在旧版本文件被删除后经启动器执行的 `rg` 等）执行的是那时路径上的文件；turn 进行中装入新版本时它们运行未经套件验证的代码，主进程仍是核对过的版本（证据与边界见 ADR-030 决定 9“R3”）。
  - 首个输入之前的再核对（R1、R2 的同一决定）：pi 的 RPC 与 codex App Server 在发出工作输入之前比较启动器与实现路径的 (dev, ino, ctime)，变了即取消、不发输入。它收窄 E2 主脚本的替换、同一 inode 的就地改写（ctime 变）与启动后、首个输入之前的路径替换；不覆盖答复之后才加载的包内文件与解释器、首个输入之后的变化，以及没有先行答复的 claude stream-json 与 codex exec。
  - turn 中的再核对（R3 的同一决定）：每 200 ms 同样比较，变了只记 `adapter.diagnostic{IMPLEMENTATION_CHANGED_IN_TURN}`，turn 照常结束。所有者先选了“变了即结束该 turn”，设计审查第 4 轮指出它与受锁的 REQ-027 行为 4、失败模式 5 与 AC-027-04 矛盾，所有者改选只记录（2026-11-14）。只就地替换包内辅助文件而启动器与实现都不变时没有记录。
- **接受、有界的余项**（ADR-030 决定 13）：
  - (a) 状态命令一直说“已登录”而令牌已失效时，同一身份的 turn 鉴权失败在本 host 生命周期内不清除；恢复靠重新登录后重启 host，每次重启至多再失败一个 turn（上一个生命周期的结算不进入新 host 的注册表）。
  - (b) 每次身份变化，已有会话的职位上每个到期 Task 至多消耗一个被拒的 Attempt（`attempt_count` 加 1，prepare 拒绝），之后等待已验证且新鲜的会话，不再派发。
  - (c) 跨 HoH 升级被对账的 Capability/Model 失败，若其会话没有身份（旧版本授予），不写排除记录而写 `team.exclusion_skipped`，该绑定至多多一次失败的 turn。
  - (d) 每次 HoH 升级，每个 Agent 在写租约空闲时重跑一次套件，期间新 turn 等待。
- **再核对的界限**：闸门与首个输入之前的再核对只发现身份戳不符而身份不变（chmod、xattr、同内容替换）时按瞬时类结算，受 ADR-020 的重试封顶约束（第 9 个失败的 Attempt 之后 NEED_DECISION）；turn 中的再核对每个新身份戳一条诊断。

## 工具退出语义

- 包自测：0 表示启动包通过；product 缺实现或清单时返回 3。
- 原生桥：原生进程失败返回非 0；超时 124，中断 130，缺 CLI 127，不支持参数或以 root 运行 78，attempt 目录已存在 64，`--report-out` 无法生成有效报告 65。
- bootstrap：用法错误 64，能力缺失 3/78。
- run_check：拒绝执行时返回 1，否则返回命令退出码；源码被改或产物缺失时返回非 0。
- traceability.sh：每个范围内 TEST 满足且没有无效成员时 0，否则 1；不经 run_check（缺 `HOH_EVIDENCE_DIR`/`HOH_CANDIDATE_FILE`）运行为 64。
- independent.sh：报告 PASS 且没有 critical/high 时 0；每次尝试都是外部阻塞时 3；其余 1；不经 run_check 运行为 64。

JSON 输出与 stderr 诊断分开。任何返回 0 都不意味着另一层级的产品验收已通过。
