#!/usr/bin/env bash
# Development/test infrastructure for HoH checks (CR-003 D3). Idempotent; run as the non-root development
# user with working `sudo -n` in the dedicated VM. Not part of the HoH product.
#   strace          AC-006-02 (doctor never opens credential files)
#   sqlite3         external connection in AC-062-01, manual DB inspection
#   test sshd       REQ-015/REQ-061 SSH and port-forward tests. scripts/dev/extract-test-sshd.sh downloads the
#                   distribution openssh-server package and EXTRACTS it into .hoh-dev/tools/openssh-server/<version>/,
#                   never installs it: a package install creates /etc/ssh/sshd_config and enables/starts ssh.socket
#                   on a fresh VM (CR3R-03, CR4R-03). Only its library dependencies are installed. Each test starts
#                   its own unprivileged sshd with a temp config, host key, 127.0.0.1 and a free port, adding
#                   SshdSessionPath/SshdAuthPath only for the helpers the package ships (docs/22, CR5R-02).
#   qemu + kvm      fresh-VM deployment checks (REQ-057/066); user added to the kvm group
#   cloud-image-utils  cloud-init seed images for those VMs
#   Playwright deps system libraries for Chromium; browsers are installed by web/ (M6) from its own lockfile
#   cargo-deny      license/source/ban policy in the static check (deny.toml)
#   user linger     systemd --user services survive logout (AC-005-04, soak)
#   M4 measurement  (CR-028 §5.1 C1/D4, M4-T03 Q3/Q14) the D4 measurement lock /run/lock/hoh-m4-measure.lock by a
#                   tmpfiles.d policy (re-created at every boot; HoH never creates, unlinks or replaces it), registered
#                   per boot_id by scripts/product/m4measure; and a loop-mounted ext4 image on the project disk for the
#                   real-ENOSPC tests (TEST-064-04). `--m4-only` sets up just these two.
# Writes .hoh-dev/test-infra.json with the resolved versions.
set -Eeuo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)"
CARGO_DENY_VERSION=0.20.2      # 2026-07-09, MSRV 1.88
PLAYWRIGHT_VERSION=1.64.1      # 2026-10-14; only its install-deps step is used here
DRY=0
M4_ONLY=0
M4_LOCK=/run/lock/hoh-m4-measure.lock
M4_CONF=/etc/tmpfiles.d/hoh-m4-measure.conf
# Machine-wide test files live beside the main checkout (its parent directory, shared by every worktree): the test slot,
# the D4 registry and the ENOSPC image; no source names a home path (M4T03A-012). Without a git checkout there is no
# such place: then all three must be given, as absolute paths, or nothing is done (M4T03A-206).
if common="$(git -C "$ROOT" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)"; then
  DEV_DIR="$(dirname -- "$(dirname -- "$common")")"
elif [[ -n "${HOH_TEST_SLOT:-}" && -n "${HOH_ENOSPC_IMAGE:-}" && -n "${HOH_ENOSPC_MOUNT:-}" ]]; then
  DEV_DIR=
else
  echo 'test-infra: no git checkout to place the machine-wide test files beside; set HOH_TEST_SLOT, HOH_ENOSPC_IMAGE and HOH_ENOSPC_MOUNT' >&2
  exit 64
fi
for given in HOH_TEST_SLOT HOH_ENOSPC_IMAGE HOH_ENOSPC_MOUNT HOH_ENOSPC_CLONE_IMAGE HOH_ENOSPC_CLONE_MOUNT; do
  if [[ -n "${!given:-}" && "${!given}" != /* ]]; then
    echo "test-infra: $given must be an absolute path" >&2
    exit 64
  fi
done
ENOSPC_IMAGE="${HOH_ENOSPC_IMAGE:-$DEV_DIR/.hoh-enospc.img}"
ENOSPC_MOUNT="${HOH_ENOSPC_MOUNT:-$DEV_DIR/.hoh-enospc}"
ENOSPC_MIB=64
# ENOSPC_CLONE_MIB is a derived upper bound for the second loop image (S2D-R1), not a measurement.
# Formal backfill exec 20261222T013305-fe7080:
#   state.db file_bytes 784461824 (page_count 191519 * page_size 4096)
#   objects bytes 173365637; other project files 143; one project 957827604
# Index growth after the rebuild was not measured. Bound it by another state.db
# (784461824): the events the new indexes point at, not a page per row.
# WAL peak: wal_autocheckpoint stays at the SQLite default of 1000 pages, and one
# batch can be in flight, so 2 * 1000 * 4096 = 8192000.
# Seeded logs: 4 * 8388608 + 8388607 = 41943039.
# min_free 33554432 (32 MiB). margin 67108864 (64 MiB).
# Sum 1893087763 bytes, about 1805 MiB. Round up to 2048 MiB.
# Not in the sum, and covered by the rounding up: the 21,006 objects end on 4 KiB blocks (+34 MiB), and ext4's own share
# of the image (131072 inodes of 256 bytes are 32 MiB, and its journal).
ENOSPC_CLONE_MIB=2048
M4_CLONE=0
RESET=0
RESET_MOUNTED=0
ENOSPC_CLONE_IMAGE="${HOH_ENOSPC_CLONE_IMAGE:-$(dirname -- "$ENOSPC_IMAGE")/.hoh-enospc-clone.img}"
ENOSPC_CLONE_MOUNT="${HOH_ENOSPC_CLONE_MOUNT:-$(dirname -- "$ENOSPC_MOUNT")/.hoh-enospc-clone}"
for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY=1;;
    --m4-only) M4_ONLY=1;;
    --m4-clone) M4_CLONE=1;;
    --m4-clone-reset) RESET=1;;
    -h|--help) echo 'test-infra.sh [--dry-run] [--m4-only] [--m4-clone | --m4-clone-reset]'; exit 0;;
    *) echo "Unknown option: $arg" >&2; exit 64;;
  esac
done
APT=(strace sqlite3 qemu-system-x86 qemu-utils cloud-image-utils shellcheck jq)
# Library dependencies of the test sshd only (no SSH package, no service units).
mapfile -t SSH_LIBS < <(apt-cache depends --no-recommends --no-suggests openssh-server | awk '$1=="Depends:" && $2 ~ /^lib/ {print $2}' | sort -u)
APT+=("${SSH_LIBS[@]}")
# The M4 measurement facility: the D4 lock policy and the ENOSPC loop mount, recorded under "m4" in test-infra.json.
m4_facility() {
  local slot want
  slot="${HOH_TEST_SLOT:-$DEV_DIR/.hoh-test-slot.lock}"
  # The policy is the host's registration: the lock it creates at boot, and the slot and inode registry it pairs with.
  want="$(printf '# Managed by hoh scripts/dev/test-infra.sh: the D4 measurement lock (CR-028 section 5.1, C1)\n# hoh-m4-locks slot=%s registry=%s\nf %s 0664 %s %s -' \
    "$slot" "$(dirname -- "$slot")/.hoh-m4-measure-registry.jsonl" "$M4_LOCK" "$(id -un)" "$(id -gn)")"
  if [[ "$(sudo -n cat "$M4_CONF" 2>/dev/null || true)" != "$want" ]]; then
    printf '%s\n' "$want" | sudo -n tee "$M4_CONF" >/dev/null
  fi
  sudo -n systemd-tmpfiles --create "$M4_CONF"
  python3 "$ROOT/scripts/product/m4measure" facility > "$ROOT/.hoh-dev/m4-facility.json"
  if ! mountpoint -q "$ENOSPC_MOUNT"; then
    if [[ ! -f "$ENOSPC_IMAGE" ]]; then
      truncate -s "${ENOSPC_MIB}M" "$ENOSPC_IMAGE"
      mkfs.ext4 -q -F -m 0 -L hoh-enospc "$ENOSPC_IMAGE"
    fi
    mkdir -p "$ENOSPC_MOUNT"
    sudo -n mount -o loop,nosuid,nodev "$ENOSPC_IMAGE" "$ENOSPC_MOUNT"
    sudo -n chown "$(id -un):$(id -gn)" "$ENOSPC_MOUNT"
  fi
  python3 - "$ROOT/.hoh-dev/test-infra.json" "$ROOT/.hoh-dev/m4-facility.json" "$M4_CONF" "$ENOSPC_IMAGE" "$ENOSPC_MOUNT" "$ENOSPC_MIB" <<'PY'
import json,subprocess,sys,datetime,pathlib
out,fac,conf,img,mnt,mib=sys.argv[1:]
p=pathlib.Path(out);data=json.loads(p.read_text()) if p.exists() else {'schema_version':'1.1'}
run=lambda *a:subprocess.run(a,capture_output=True,text=True).stdout.strip()
src,fstype,size=(run('findmnt','-n','-o','SOURCE,FSTYPE,SIZE',mnt).split()+['','',''])[:3]
kept={k:v for k,v in (data.get('m4') or {}).items() if k=='enospc_clone'}
data['m4']={'at':datetime.datetime.now(datetime.timezone.utc).isoformat(),
  'measurement_lock':{**json.loads(pathlib.Path(fac).read_text()),'tmpfiles_conf':conf,
                      'cleanup':f'sudo -n rm -f {conf} (the lock file goes with the next boot)'},
  'enospc':{'image':img,'mount':mnt,'size_mib':int(mib),'source':src,'fstype':fstype,'size':size,
            'loop':run('losetup','-j',img),'owner':run('stat','-c','%U:%G',mnt),
            'cleanup':f'sudo -n umount {mnt} && rm -f {img}'},**kept}
if data['m4']['enospc']['fstype']!='ext4':sys.exit(f'ENOSPC mount {mnt} is not ext4: {data["m4"]["enospc"]}')
p.write_text(json.dumps(data,indent=2)+'\n');print(json.dumps(data['m4'],indent=2))
PY
  rm -f "$ROOT/.hoh-dev/m4-facility.json"
  if [[ "$M4_CLONE" == 1 ]]; then
    m4_clone_facility
  fi
}
# The second image is opt-in (--m4-clone). --m4-only and a full run without the flag do not create it, and keep its entry.
# What is already there is judged before anything is changed: exit 69 with one line.
m4_clone_preflight() {
  local want=$(( ENOSPC_CLONE_MIB * 1024 * 1024 )) held=0 parent need avail src fstype options
  if [[ -L "$ENOSPC_IMAGE" || -L "$ENOSPC_MOUNT" || -L "$ENOSPC_CLONE_IMAGE" || -L "$ENOSPC_CLONE_MOUNT" || -L "$ENOSPC_CLONE_MOUNT/lost+found" ||
        ( -e "$ENOSPC_CLONE_MOUNT" && ! -d "$ENOSPC_CLONE_MOUNT" ) ]]; then
    echo 'test-infra: invalid clone path or symbolic link' >&2
    exit 69
  fi
  if (( RESET )) || [[ -e "$ENOSPC_CLONE_IMAGE" ]]; then
    if [[ ! -f "$ENOSPC_CLONE_IMAGE" || "$(stat -c %s -- "$ENOSPC_CLONE_IMAGE")" != "$want" ]]; then
      echo "test-infra: $ENOSPC_CLONE_IMAGE is not a file of $want bytes" >&2
      exit 69
    fi
    held=$(( $(stat -c '%b * %B' -- "$ENOSPC_CLONE_IMAGE") ))
  fi
  if mountpoint -q "$ENOSPC_CLONE_MOUNT"; then
    read -r src fstype options < <(findmnt -n -o SOURCE,FSTYPE,OPTIONS --mountpoint "$ENOSPC_CLONE_MOUNT" | tail -n 1) || true
    if [[ "$fstype" != ext4 || ",$options," != *,nosuid,* || ",$options," != *,nodev,* ||
          ! "$(losetup -n -O BACK-FILE "$src")" -ef "$ENOSPC_CLONE_IMAGE" ]]; then
      echo "test-infra: $ENOSPC_CLONE_MOUNT is $src ($fstype $options), not $ENOSPC_CLONE_IMAGE as ext4 nosuid,nodev" >&2
      exit 69
    fi
    RESET_MOUNTED=1
  elif (( RESET && $? != 32 )); then
    echo 'test-infra: cannot verify the recorded clone mount point' >&2
    exit 69
  fi
  parent="$(dirname -- "$ENOSPC_CLONE_IMAGE")"
  # What the sparse image does not hold yet plus a named 1 GiB reserve, so a round never fills the project disk.
  need=$(( want - held + 1024 * 1024 * 1024 ))
  avail="$(df -B1 --output=avail "$parent" | awk 'NR==2 {print $1}')"
  if [[ -z "$avail" || "$avail" -lt "$need" ]]; then
    echo "test-infra: $parent has ${avail:-0} bytes, the clone image needs $need" >&2
    exit 69
  fi
}
# A successful umount can leave a stacked mount or another loop mapping. Only mountpoint's 32 proves absence.
m4_clone_require_idle() {
  local status=0 loops
  mountpoint -q "$ENOSPC_CLONE_MOUNT" || status=$?
  if (( status != 32 )) || ! loops="$(losetup -j "$ENOSPC_CLONE_IMAGE")" || [[ -n "$loops" ]]; then
    echo 'test-infra: recorded clone mount point or loop device is still in use or cannot be verified' >&2
    exit 69
  fi
}
m4_clone_facility() {
  if (( RESET )) || ! mountpoint -q "$ENOSPC_CLONE_MOUNT"; then
    if (( RESET )) || [[ ! -f "$ENOSPC_CLONE_IMAGE" ]]; then
      if (( RESET )); then
        if (( RESET_MOUNTED )); then
          sudo -n umount "$ENOSPC_CLONE_MOUNT" || exit 69
        fi
        m4_clone_require_idle
      else
        truncate -s "${ENOSPC_CLONE_MIB}M" "$ENOSPC_CLONE_IMAGE"
      fi
      mkfs.ext4 -q -F -m 0 -L hoh-enospc-clone "$ENOSPC_CLONE_IMAGE"
    fi
    mkdir -p "$ENOSPC_CLONE_MOUNT"
    sudo -n mount -o loop,nosuid,nodev "$ENOSPC_CLONE_IMAGE" "$ENOSPC_CLONE_MOUNT"
  fi
  if [[ -L "$ENOSPC_CLONE_MOUNT/lost+found" || ! -d "$ENOSPC_CLONE_MOUNT/lost+found" ||
        "$(stat -c %d "$ENOSPC_CLONE_MOUNT")" != "$(stat -c %d "$ENOSPC_CLONE_MOUNT/lost+found")" ]]; then
    echo 'test-infra: expected lost+found on the clone mount' >&2
    exit 69
  fi
  # lost+found too: mkfs gives it to root alone, and the round has to read that it is empty.
  sudo -n chown "$(id -un):$(id -gn)" "$ENOSPC_CLONE_MOUNT" "$ENOSPC_CLONE_MOUNT/lost+found"
  python3 - "$ROOT/.hoh-dev/test-infra.json" "$ENOSPC_CLONE_IMAGE" "$ENOSPC_CLONE_MOUNT" "$ENOSPC_CLONE_MIB" <<'PY'
import json, shlex, subprocess, sys, pathlib
out, img, mnt, mib = sys.argv[1:]
p = pathlib.Path(out)
data = json.loads(p.read_text()) if p.exists() else {'schema_version': '1.1'}
data.setdefault('m4', {})
run = lambda *a: subprocess.run(a, capture_output=True, text=True, check=True).stdout.strip()
src, fstype, size = (run('findmnt', '-n', '-o', 'SOURCE,FSTYPE,SIZE', mnt).split() + ['', '', ''])[:3]
data['m4']['enospc_clone'] = {
    'image': img, 'mount': mnt, 'size_mib': int(mib), 'source': src, 'fstype': fstype, 'size': size,
    'loop': run('losetup', '-j', img), 'owner': run('stat', '-c', '%U:%G', mnt),
    'cleanup': f'sudo -n umount {shlex.quote(mnt)} && rm -f {shlex.quote(img)}'}
if data['m4']['enospc_clone']['fstype'] != 'ext4':
    sys.exit(f'ENOSPC clone mount {mnt} is not ext4: {data["m4"]["enospc_clone"]}')
part = p.with_suffix('.json.part')
part.write_text(json.dumps(data, indent=2) + '\n')
part.replace(p)
print(json.dumps(data['m4']['enospc_clone'], indent=2))
PY
}
if (( RESET || M4_CLONE )); then
  # Reset uses only the recorded pair. Compare separate arguments (colons are valid in paths), including hard links.
  mapfile -d '' -t clone < <(python3 - "$RESET" "$ROOT/.hoh-dev/test-infra.json" "$ENOSPC_CLONE_MIB" \
    "$ENOSPC_CLONE_IMAGE" "$ENOSPC_CLONE_MOUNT" "$ENOSPC_IMAGE" "$ENOSPC_MOUNT" <<'PY'
import json, os, sys
reset, record, size, image, mount, *other = sys.argv[1:]
try:
    if reset == '1':
        with open(record) as f:
            m4 = json.load(f)['m4']
        rec = m4['enospc_clone']
        if type(rec['size_mib']) is not int or rec['size_mib'] != int(size) or rec['fstype'] != 'ext4':
            sys.exit(1)
        image, mount = rec['image'], rec['mount']
        if 'enospc' in m4:
            other.extend([m4['enospc']['image'], m4['enospc']['mount']])
    paths = [image, mount, *other]
    for path in paths:
        if not os.path.isabs(path) or '\0' in path:
            sys.exit(1)
    for n, path in enumerate((image, mount)):
        for peer in paths[n+1:]:
            pair = os.path.realpath(path), os.path.realpath(peer)
            if os.path.commonpath(pair) in pair:
                sys.exit(1)
            try:
                if os.path.samefile(path, peer):
                    sys.exit(1)
            except FileNotFoundError:
                pass
    print(image, mount, sep='\0', end='\0')
except (KeyError, OSError, ValueError, TypeError):
    sys.exit(1)
PY
)
  if (( ${#clone[@]} != 2 )); then
    echo 'test-infra: expected a separate clone facility and a valid record for reset' >&2
    (( RESET )) && exit 69
    exit 64
  fi
  ENOSPC_CLONE_IMAGE="${clone[0]}"
  ENOSPC_CLONE_MOUNT="${clone[1]}"
fi
if (( RESET && DRY )); then
  echo 'DRY RUN: would umount if mounted, check for mounts and loops, format, mount, chown and record only the registered clone'
  exit 0
fi
if [[ "$DRY" == 1 ]]; then
  printf 'DRY RUN: would install apt packages: %s\n' "${APT[*]}"
  printf 'DRY RUN: write %s (f %s 0664 %s), create the lock, register it for this boot; loop-mount a %s MiB ext4 %s at %s\n' \
    "$M4_CONF" "$M4_LOCK" "$(id -un)" "$ENOSPC_MIB" "$ENOSPC_IMAGE" "$ENOSPC_MOUNT"
  printf 'DRY RUN: extract openssh-server into .hoh-dev/tools (not installed; only a marked legacy hoh drop-in is removed, no ssh unit is touched); add %s to kvm, enable linger, playwright@%s install-deps chromium, cargo-deny@%s\n' "$USER" "$PLAYWRIGHT_VERSION" "$CARGO_DENY_VERSION"
  if [[ "$M4_CLONE" == 1 ]]; then
    printf 'DRY RUN: loop-mount a %s MiB ext4 %s at %s (enospc-clone, separate from the %s MiB facility)\n' \
      "$ENOSPC_CLONE_MIB" "$ENOSPC_CLONE_IMAGE" "$ENOSPC_CLONE_MOUNT" "$ENOSPC_MIB"
  fi
  exit 0
fi
[[ "$(id -u)" != 0 ]] || { echo 'Run as the non-root development user.' >&2; exit 78; }
sudo -n true 2>/dev/null || { echo 'Needs working sudo -n in the dedicated VM.' >&2; exit 78; }
[[ -f "$ROOT/.hoh-dev/env.sh" ]] && source "$ROOT/.hoh-dev/env.sh"
if (( RESET )); then
  m4_clone_preflight
  m4_clone_facility
  exit 0
fi
if [[ "$M4_CLONE" == 1 ]]; then
  m4_clone_preflight
fi
mkdir -p "$ROOT/.hoh-dev"
if [[ "$M4_ONLY" == 1 ]]; then
  m4_facility
  exit 0
fi

missing=()
for p in "${APT[@]}"; do dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'install ok installed' || missing+=("$p"); done
if ((${#missing[@]})); then
  sudo -n apt-get update -q
  sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -y -q "${missing[@]}"
fi

# An earlier revision of this script wrote a system sshd drop-in; remove only that file (identified by its
# marker line) and never restart, enable or unmask the system ssh service.
legacy=/etc/ssh/sshd_config.d/50-hoh-test-loopback.conf
if sudo -n test -f "$legacy" && sudo -n grep -q '^# Managed by hoh scripts/dev/test-infra.sh' "$legacy"; then
  sudo -n rm -f -- "$legacy"
fi
SSH_VERSION="${HOH_TEST_SSHD_VERSION:-$(apt-cache policy openssh-server | awk '$1=="Candidate:"{print $2}')}"
SSH_DIR="$(HOH_TEST_SSHD_VERSION="$SSH_VERSION" bash "$ROOT/scripts/dev/extract-test-sshd.sh" "$ROOT/.hoh-dev/tools")"
[[ -x "$SSH_DIR/usr/sbin/sshd" ]] || { printf 'test sshd not found at %q\n' "$SSH_DIR" >&2; exit 69; }

getent group kvm | grep -qw "$USER" || sudo -n usermod -aG kvm "$USER"
[[ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null)" == yes ]] || sudo -n loginctl enable-linger "$USER"

npx --yes "playwright@${PLAYWRIGHT_VERSION}" install-deps chromium

if ! cargo deny --version 2>/dev/null | grep -q "$CARGO_DENY_VERSION"; then
  cargo install --locked "cargo-deny@${CARGO_DENY_VERSION}"
fi

python3 - "$ROOT/.hoh-dev/test-infra.json" "$PLAYWRIGHT_VERSION" "$SSH_VERSION" "$SSH_DIR" <<'PY'
import json,subprocess,sys,datetime,hashlib,pathlib
def out(cmd):
    try:return subprocess.run(cmd,capture_output=True,text=True,timeout=20).stdout.strip().splitlines()[0]
    except Exception:return 'unknown'
pkgs={p:out(['dpkg-query','-W','-f=${Version}',p]) for p in ['strace','sqlite3','qemu-system-x86','qemu-utils','cloud-image-utils','shellcheck','jq']}
ssh=pathlib.Path(sys.argv[4]);bins={'sshd':'usr/sbin/sshd','sshd_session':'usr/lib/openssh/sshd-session','sshd_auth':'usr/lib/openssh/sshd-auth'}
# sshd-session (OpenSSH >= 9.8) and sshd-auth (>= 10.0) are absent from older packages: recorded as null.
entry=lambda f:{'path':str(f),'sha256':hashlib.sha256(f.read_bytes()).hexdigest()} if f.is_file() else None
test_sshd={'package':'openssh-server','version':sys.argv[3],'installed_as_system_package':False,'dir':str(ssh),
           **{k:entry(ssh/v) for k,v in bins.items()}}
if test_sshd['sshd'] is None:sys.exit(f'test sshd missing under {ssh}')
try:old=json.load(open(sys.argv[1]))['m4']['enospc_clone']
except (OSError,ValueError,KeyError,TypeError):old=None
data={'schema_version':'1.1','at':datetime.datetime.now(datetime.timezone.utc).isoformat(),'apt':pkgs,'test_sshd':test_sshd,
      'cargo_deny':out(['cargo','deny','--version']),'playwright_install_deps':sys.argv[2],
      'kvm_group_configured':'kvm' in out(['id','-nG',subprocess.run(['id','-un'],capture_output=True,text=True).stdout.strip()]).split(),
      'linger':out(['loginctl','show-user',subprocess.run(['id','-un'],capture_output=True,text=True).stdout.strip(),'-p','Linger','--value']),
      'note':'kvm group membership applies to new login sessions; until then qemu uses sg kvm or falls back to TCG.',
      **({'m4':{'enospc_clone':old}} if old else {})}
json.dump(data,open(sys.argv[1],'w'),indent=2);print(json.dumps(data,indent=2))
PY
m4_facility
