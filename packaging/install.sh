#!/usr/bin/env bash
# The wingsuit installer: puts wingsuit into your home directory without sudo,
# adds it to the applications menu and the desktop, runs the setup wizard and
# starts the chat window.
#
#   curl -fsSL https://raw.githubusercontent.com/loak7993-code/wingsuit/main/packaging/install.sh | sh
#   bash packaging/install.sh            (from a checkout)
#
# It writes only under your home directory (or --prefix), never uses sudo,
# and checks every download before it installs it. See --help for the options.

# "curl ... | sh" runs this file with whatever shell 'sh' is. On Debian that
# is dash, which has no pipefail: run it again with bash.
if [ -z "${BASH_VERSION:-}" ]; then
  if [ -f "$0" ]; then
    exec bash "$0" "$@"
  fi
  self="${WINGSUIT_INSTALL_URL:-https://raw.githubusercontent.com/loak7993-code/wingsuit/main/packaging/install.sh}"
  if command -v bash >/dev/null 2>&1 && command -v curl >/dev/null 2>&1; then
    echo "wingsuit installer: starting again with bash, which it needs." >&2
    curl -fsSL "$self" | bash -s -- "$@"
    exit
  fi
  echo "wingsuit's installer needs bash. Install it with your package manager (for example: sudo apt install bash) and run it again." >&2
  exit 1
fi
set -euo pipefail
# A path containing '&' must not turn into the matched text in a substitution.
shopt -u patsub_replacement 2>/dev/null || true
umask 022

REPO="${WINGSUIT_REPO:-loak7993-code/wingsuit}"
RELEASES="${WINGSUIT_RELEASE_URL:-https://github.com/$REPO/releases}"
SELF_URL="${WINGSUIT_INSTALL_URL:-https://raw.githubusercontent.com/$REPO/main/packaging/install.sh}"
BRANCH="${WINGSUIT_BRANCH:-main}"
RUST_MIN_MAJOR=1
RUST_MIN_MINOR=88

# BEGIN distro table
# One line per distribution family, kept equal to the FAMILIES table in
# crates/wingsuit/src/onboard/distro.rs by a test there:
#   ids (ID and ID_LIKE from /etc/os-release) | package manager | packages a build from source needs
WINGSUIT_BUILD_DEPS='
arch manjaro endeavouros endeavour-arch endeavour garuda cachyos artix steamos arcolinux biglinux | pacman | base-devel rust pkgconf wayland pipewire libxkbcommon vulkan-icd-loader mesa-vulkan-drivers
debian ubuntu linuxmint pop kali zorin elementary neon deepin pureos tuxedo | apt | build-essential pkg-config libpipewire-0.3-dev libwayland-dev wayland-protocols libxkbcommon-dev libvulkan1 mesa-vulkan-drivers
fedora rhel centos almalinux rocky ol amzn nobara bazzite eln | dnf | gcc pkgconf-pkg-config pipewire-devel wayland-devel libxkbcommon-devel vulkan-loader mesa-vulkan-drivers
opensuse opensuse-leap opensuse-tumbleweed sles sled suse | zypper | gcc pkg-config pipewire-devel wayland-devel libxkbcommon-devel vulkan-loader Mesa-vulkan-drivers
alpine postmarketos | apk | build-base rust pkgconf pipewire-dev wayland-dev libxkbcommon-dev vulkan-loader mesa-vulkan-drivers
void | xbps | base-devel rust pkg-config pipewire-devel wayland-devel libxkbcommon-devel Vulkan-Loader mesa-vulkan-drivers
nixos | nix | rustc cargo pkg-config wayland libxkbcommon pipewire vulkan-loader vulkan-headers
gentoo funtoo | portage | dev-lang/rust virtual/pkg-config media-video/pipewire dev-libs/wayland x11-libs/libxkbcommon media-libs/vulkan-loader
'
# END distro table

ASSUME_YES=0
PREFIX="$HOME/.local"
VERSION=""
FROM_SOURCE=0
DESKTOP_SHORTCUT=""      # empty: when the desktop folder exists
AUTOSTART=""             # empty: asked in the wizard, default no
ONBOARD=1
LAUNCH=1
DRY_RUN=0
UNINSTALL=0
PURGE=0

WORK=""
STAGING=""

usage() {
  cat <<'USAGE'
wingsuit installer. Installs into ~/.local without sudo, adds the applications
menu entry and a desktop launcher, runs the setup wizard and starts the chat.

Usage:
  curl -fsSL https://raw.githubusercontent.com/loak7993-code/wingsuit/main/packaging/install.sh | sh
  bash packaging/install.sh [options]

Options:
  --yes                  Take every default and ask nothing
  --prefix DIR           Install under DIR instead of ~/.local (DIR/opt/wingsuit, DIR/bin)
  --version TAG          Install a GitHub release by its tag (default: the latest)
  --from-source          Build here instead of downloading the prebuilt build
  --desktop-shortcut     Put a launcher on the desktop (default: when the folder exists)
  --no-desktop-shortcut  Put no launcher on the desktop
  --autostart            Start wingsuit when you log in (default: asked, no)
  --no-autostart         Do not start wingsuit at login
  --no-onboard           Skip the setup wizard (run it later: wingsuit onboard)
  --no-launch            Do not start the chat window at the end
  --dry-run              Print what would be done and do nothing
  --uninstall            Remove what this installer added
  --purge                With --uninstall: also remove the settings, key, models and record
  -h, --help             This text

Environment for tests and unusual setups:
  WINGSUIT_OS_RELEASE    A file to read instead of /etc/os-release
  WINGSUIT_RELEASE_URL   Where releases come from instead of GitHub
  WINGSUIT_SOURCE_URL    The source archive for --from-source without a checkout
  WINGSUIT_BRANCH        The branch to build from (default: main)
USAGE
}

say() { printf '     %s\n' "$1"; }
step() { printf '\n%s/5  %s\n' "$1" "$2"; }
die() { printf 'wingsuit installer: %s\n' "$1" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --yes) ASSUME_YES=1 ;;
    --prefix) [ $# -ge 2 ] || die "$1 needs a directory"; PREFIX="$2"; WINGSUIT_PREFIX_GIVEN=1; shift ;;
    --prefix=*) PREFIX="${1#--prefix=}"; WINGSUIT_PREFIX_GIVEN=1 ;;
    --version) [ $# -ge 2 ] || die "$1 needs a tag"; VERSION="$2"; shift ;;
    --version=*) VERSION="${1#--version=}" ;;
    --from-source) FROM_SOURCE=1 ;;
    --desktop-shortcut) DESKTOP_SHORTCUT=1 ;;
    --no-desktop-shortcut) DESKTOP_SHORTCUT=0 ;;
    --autostart) AUTOSTART=1 ;;
    --no-autostart) AUTOSTART=0 ;;
    --no-onboard) ONBOARD=0 ;;
    --no-launch) LAUNCH=0 ;;
    --dry-run) DRY_RUN=1 ;;
    --uninstall) UNINSTALL=1 ;;
    --purge) PURGE=1 ;;
    -h|--help) usage; exit 0 ;;
    --hints) MODE=hints ;;
    *) usage >&2; printf '\nwingsuit installer: unknown option %s\n' "$1" >&2; exit 2 ;;
  esac
  shift
done

MODE="${MODE:-install}"

# ---- What this machine is ---------------------------------------------------

os_release_field() {
  # The value of one field of os-release, without its quotes.
  local file="${WINGSUIT_OS_RELEASE:-/etc/os-release}" line name="$1"
  [ -r "$file" ] || return 0
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      "$name="*)
        line="${line#*=}"
        line="${line#\"}"
        printf '%s\n' "${line%\"}"
        return 0
        ;;
    esac
  done < "$file"
}

distro_name() {
  local name
  name="$(os_release_field PRETTY_NAME)"
  [ -n "$name" ] || name="$(os_release_field NAME)"
  [ -n "$name" ] || name="an unknown distribution"
  printf '%s\n' "$name"
}

# ID first, then every ID_LIKE, in lower case, one per line.
distro_ids() {
  local id like token
  id="$(os_release_field ID)"
  like="$(os_release_field ID_LIKE)"
  for token in $id $like; do
    printf '%s\n' "${token,,}"
  done
}

# The line of the table for this distribution, or nothing.
distro_line() {
  local id line ids
  for id in $(distro_ids); do
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      ids=" ${line%%|*} "
      case "$ids" in *" $id "*) printf '%s\n' "$line"; return 0 ;; esac
    done <<< "$WINGSUIT_BUILD_DEPS"
  done
  return 1
}

# A package manager in sight when the distribution is not in the table.
manager_on_path() {
  local program
  for program in pacman apt-get dnf zypper apk xbps-query nix portageq; do
    if command -v "$program" >/dev/null 2>&1; then
      case "$program" in
        apt-get) printf 'apt\n' ;;
        xbps-query) printf 'xbps\n' ;;
        *) printf '%s\n' "$program" ;;
      esac
      return 0
    fi
  done
  return 1
}

manager_of() {
  local line
  if line="$(distro_line)"; then
    line="${line#*|}"
    printf '%s\n' "${line%%|*}" | tr -d ' '
    return 0
  fi
  manager_on_path || true
}

# The command a person runs to install packages with this manager.
manager_install() {
  local manager="$1"
  shift
  case "$manager" in
    pacman) printf 'sudo pacman -S --needed %s\n' "$*" ;;
    apt) printf 'sudo apt install %s\n' "$*" ;;
    dnf) printf 'sudo dnf install %s\n' "$*" ;;
    zypper) printf 'sudo zypper install %s\n' "$*" ;;
    apk) printf 'sudo apk add %s\n' "$*" ;;
    xbps) printf 'sudo xbps-install -S %s\n' "$*" ;;
    nix) printf 'nix-shell -p %s\n' "$*" ;;
    portage) printf 'sudo emerge --ask %s\n' "$*" ;;
    *) return 1 ;;
  esac
}

detect_arch() {
  case "$(uname -m)" in
    x86_64|amd64) printf 'x86_64\n' ;;
    aarch64|arm64) printf 'aarch64\n' ;;
    *) printf 'unknown\n' ;;
  esac
}

detect_libc() {
  if command -v getconf >/dev/null 2>&1 && getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
    printf 'gnu\n'
  elif ls /lib/ld-musl-* /lib64/ld-musl-* /usr/lib/ld-musl-* >/dev/null 2>&1; then
    printf 'musl\n'
  elif command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | head -n 1 | grep -qi musl; then
    printf 'musl\n'
  else
    printf 'gnu\n'
  fi
}

libc_name() {
  case "$1" in gnu) printf 'glibc\n' ;; *) printf '%s\n' "$1" ;; esac
}

# ---- Tools ------------------------------------------------------------------

# Downloads a file, resuming what is already there. Works with curl or wget.
fetch() {
  local url="$1" dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl --fail --location --silent --show-error --retry 5 --retry-all-errors \
      --connect-timeout 20 --continue-at - --output "$dest" "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget --quiet --tries=5 --timeout=20 --continue --output-document="$dest" "$url"
  else
    return 1
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d ' ' -f 1
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$1" | awk '{print $NF}'
  else
    return 1
  fi
}

# True when the file's checksum is the one SHA256SUMS lists for the asset.
verified() {
  local sums="$1" asset="$2" file="$3" want have
  want="$(awk -v n="$asset" '$2 == n || $2 == "*" n { print tolower($1); exit }' "$sums")"
  if [ -z "$want" ]; then
    say "SHA256SUMS has no line for $asset. Nothing was installed."
    return 2
  fi
  have="$(sha256_of "$file")"
  if [ "$have" != "$want" ]; then
    say "The download of $asset does not match its checksum. Nothing was installed; try again."
    return 2
  fi
}

# A path for a person to read: the home directory as "~".
tilde() {
  case "$1" in
    "$HOME") printf '~\n' ;;
    "$HOME"/*) printf '~%s\n' "${1#"$HOME"}" ;;
    *) printf '%s\n' "$1" ;;
  esac
}

# A path the way a Desktop Entry writes it in Exec: quoted when it has a
# character the format reserves.
exec_word() {
  local text="$1"
  case "$text" in
    *[!A-Za-z0-9_./-]*) text="\"$(printf '%s' "$text" | sed -e 's/[\\"`]/\\&/g')\"" ;;
  esac
  printf '%s\n' "$text"
}

# Writes the launcher entry for the binary at this path.
write_entry() {
  local template="$1" target="$2" mode="$3" content exec
  exec="$(exec_word "$BIN/wingsuit")"
  content="$(cat "$template")"
  content="${content/Exec=wingsuit chat/Exec=$exec chat}"
  mkdir -p "$(dirname "$target")"
  printf '%s\n' "$content" > "$target.new"
  chmod "$mode" "$target.new"
  mv "$target.new" "$target"
}

tty_available() {
  [ -t 0 ] && return 0
  [ -r /dev/tty ] || return 1
  ( : </dev/tty ) 2>/dev/null
}

# True when the script is a file on disk (not piped in): its directory, or nothing.
script_dir() {
  local source="${BASH_SOURCE[0]}"
  if [ -n "$source" ] && [ -f "$source" ]; then
    (cd "$(dirname "$source")" && pwd)
  fi
  return 0
}

# ---- Where things go --------------------------------------------------------

paths() {
  case "$PREFIX" in
    /*) ;;
    *) PREFIX="$PWD/$PREFIX" ;;
  esac
  OPT="$PREFIX/opt/wingsuit"
  BIN="$PREFIX/bin"
  WINGSUIT="$BIN/wingsuit"
  DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
  CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"
  STATE="${XDG_STATE_HOME:-$HOME/.local/state}"
  CACHE="${XDG_CACHE_HOME:-$HOME/.cache}"
  DESKTOP_DIR="$(desktop_dir)"
}

# The desktop folder: what xdg-user-dir says, else ~/Desktop, when it exists.
desktop_dir() {
  local dir=""
  if command -v xdg-user-dir >/dev/null 2>&1; then
    dir="$(xdg-user-dir DESKTOP 2>/dev/null || true)"
  fi
  if [ -z "$dir" ] || [ ! -d "$dir" ]; then
    dir="$HOME/Desktop"
  fi
  if [ -d "$dir" ]; then
    printf '%s\n' "$dir"
  fi
  return 0
}

# ---- The plan, printed by --dry-run ----------------------------------------

plan() {
  local asset="wingsuit-$ARCH-$LIBC.tar.gz" base="$RELEASES/latest/download" line manager
  [ -n "$VERSION" ] && base="$RELEASES/download/$VERSION"
  printf 'wingsuit installer: %s, %s, %s. Into your home directory, no sudo. (dry run: nothing is done)\n' "$(distro_name)" "$ARCH" "$(libc_name "$LIBC")"
  step 1 "Getting wingsuit"
  if [ "$FROM_SOURCE" = 1 ]; then
    say "would build from source into $(tilde "$OPT") (about 10 to 30 minutes)"
  else
    say "would download $base/$asset and SHA256SUMS, check the checksum,"
    say "and build from source if there is no prebuilt build for $ARCH-$LIBC"
  fi
  step 2 "Installing into $(tilde "$PREFIX")"
  say "commands: $(tilde "$WINGSUIT") and $(tilde "$BIN/wingsuit-chat")"
  step 3 "Applications menu, icon and desktop launcher"
  say "would write $(tilde "$DATA/applications/wingsuit-chat.desktop") and the icon"
  if [ -n "$DESKTOP_DIR" ] && [ "$DESKTOP_SHORTCUT" != 0 ]; then
    say "would write $(tilde "$DESKTOP_DIR/wingsuit-chat.desktop")"
  fi
  if [ "$AUTOSTART" = 1 ]; then say "would write $(tilde "$CONFIG/autostart/wingsuit-chat.desktop")"; fi
  step 4 "Setup"
  if [ "$ONBOARD" = 1 ]; then say "would run: $(tilde "$WINGSUIT") onboard"; else say "skipped (--no-onboard)"; fi
  step 5 "Starting the chat window"
  if [ "$LAUNCH" = 1 ] && [ "$ONBOARD" = 1 ]; then say "would run: $(tilde "$WINGSUIT") chat"; else say "skipped"; fi
  printf '\nOn %s, building from source needs:\n  %s\n' "$(distro_name)" "$(build_hint || true)"
}

# The command that gets the build dependencies on this distribution.
build_hint() {
  local line
  line="$(distro_line)" || return 1
  manager_install "$(manager_of)" $(say_build_packages "$line")
}

say_build_packages() {
  local line="$1"
  line="${line#*|}"
  line="${line#*|}"
  line="${line%%|*}"
  printf '%s\n' "${line## }"
}

# ---- Uninstall --------------------------------------------------------------

# What the installer and the wizard wrote under the home directory.
user_data_dirs() {
  printf '%s\n' "$CONFIG/wingsuit" "$STATE/wingsuit" "$DATA/wingsuit" "$CACHE/wingsuit"
}

uninstall() {
  local dir manager=""
  printf 'wingsuit uninstaller: %s\n' "$(tilde "$PREFIX")"
  if [ "$DRY_RUN" = 1 ]; then
    say "(dry run: nothing is removed)"
  fi
  for dir in "$OPT" "$WINGSUIT" "$BIN/wingsuit-chat" \
      "$DATA/applications/wingsuit-chat.desktop" "$CONFIG/autostart/wingsuit-chat.desktop" \
      "$DATA/icons/hicolor/128x128/apps/wingsuit.png" "$DATA/icons/hicolor/256x256/apps/wingsuit.png" \
      "$DATA/icons/hicolor/512x512/apps/wingsuit.png" "$DATA/icons/hicolor/1024x1024/apps/wingsuit.png"; do
    if [ -e "$dir" ] || [ -L "$dir" ]; then
      say "remove $dir"
      [ "$DRY_RUN" = 1 ] || rm -rf "$dir"
    fi
  done
  if [ -n "$DESKTOP_DIR" ] && [ -e "$DESKTOP_DIR/wingsuit-chat.desktop" ]; then
    say "remove $DESKTOP_DIR/wingsuit-chat.desktop"
    [ "$DRY_RUN" = 1 ] || rm -f "$DESKTOP_DIR/wingsuit-chat.desktop"
  fi
  command -v update-desktop-database >/dev/null 2>&1 && [ -d "$DATA/applications" ] && \
    update-desktop-database "$DATA/applications" 2>/dev/null || true
  # The settings, the key, the models and the record of tasks are the user's:
  # they go only when asked for.
  local keep=() answer
  for dir in $(user_data_dirs); do
    [ -e "$dir" ] && keep+=("$dir")
  done
  if [ "${#keep[@]}" -eq 0 ]; then
    say "no settings, key, models or record were found"
    return 0
  fi
  if [ "$PURGE" = 0 ] && [ "$ASSUME_YES" = 0 ] && [ "$DRY_RUN" = 0 ] && tty_available; then
    printf 'Also remove your settings, key, downloaded models and the record of tasks? [y/N] '
    IFS= read -r answer </dev/tty || answer=""
    case "$answer" in y|Y|yes|YES) PURGE=1 ;; esac
  fi
  if [ "$PURGE" = 1 ]; then
    for dir in "${keep[@]}"; do
      say "remove $dir"
      [ "$DRY_RUN" = 1 ] || rm -rf "$dir"
    done
    return 0
  fi
  say "kept (yours): ${keep[*]}"
  say "to remove those too: sh $OPT/install.sh --uninstall --purge"
}

# ---- Install ----------------------------------------------------------------

check_system() {
  [ -n "${HOME:-}" ] && [ -d "$HOME" ] || die "there is no home directory to install into"
  if [ "$(id -u)" = 0 ] && [ -z "${WINGSUIT_PREFIX_GIVEN:-}" ]; then
    die "you are root. wingsuit installs into the home directory of the user who runs it: run this as your own user, without sudo"
  fi
  [ -w "$HOME" ] || die "$HOME is not writable"
  case "$ARCH" in
    x86_64|aarch64) ;;
    *) die "wingsuit has no build for a $UNAME_M processor" ;;
  esac
  mkdir -p "$PREFIX" || die "cannot write to $PREFIX"
}

# Downloads the prebuilt build, checks it, unpacks it and tries it out.
get_release() {
  local asset="wingsuit-$ARCH-$LIBC.tar.gz" base="$RELEASES/latest/download" tar="$WORK/$asset" sums="$WORK/SHA256SUMS"
  [ -n "$VERSION" ] && base="$RELEASES/download/$VERSION"
  say "downloading the prebuilt build"
  say "$base/$asset"
  if ! fetch "$base/$asset" "$tar.part" || ! mv "$tar.part" "$tar"; then
    rm -f "$tar.part"
    say "no prebuilt build for $ARCH-$LIBC, or it could not be fetched"
    return 1
  fi
  if ! fetch "$base/SHA256SUMS" "$sums"; then
    say "the checksums could not be fetched, so the download cannot be checked. Nothing was installed."
    return 2
  fi
  verified "$sums" "$asset" "$tar" || return 2
  say "checksum ok"
  mkdir -p "$STAGING"
  if ! tar -xzf "$tar" -C "$STAGING" --strip-components=1 2>/dev/null; then
    say "the archive could not be unpacked. Nothing was installed."
    return 2
  fi
  if [ ! -x "$STAGING/bin/wingsuit" ] || [ ! -x "$STAGING/bin/wingsuit-chat" ]; then
    say "the archive does not hold both binaries. Nothing was installed."
    return 2
  fi
  if ! "$STAGING/bin/wingsuit" --version >/dev/null 2>&1; then
    say "the prebuilt build does not run here (it was built against a newer system library)"
    return 1
  fi
}

# Everything a build needs besides Rust. Stops with the command for this
# distribution when something is missing.
check_build_deps() {
  local missing=() line manager command
  command -v cc >/dev/null 2>&1 || command -v gcc >/dev/null 2>&1 || command -v clang >/dev/null 2>&1 || missing+=("a C compiler")
  command -v pkg-config >/dev/null 2>&1 || missing+=("pkg-config")
  command -v make >/dev/null 2>&1 || missing+=("make")
  if command -v pkg-config >/dev/null 2>&1; then
    pkg-config --exists libpipewire-0.3 2>/dev/null || missing+=("the PipeWire development files")
    pkg-config --exists wayland-client 2>/dev/null || missing+=("the Wayland development files")
    pkg-config --exists xkbcommon 2>/dev/null || missing+=("the libxkbcommon development files")
  fi
  [ "${#missing[@]}" -eq 0 ] && return 0
  line="$(distro_line || true)"
  say "building from source needs: $(printf '%s, ' "${missing[@]}" | sed 's/, $//')"
  if [ -n "$line" ]; then
    if [ "$LIBC" = musl ] || [ "$(printf '%s\n' "$line" | cut -d '|' -f 2 | tr -d ' ')" = nix ]; then
      say "on $(distro_name), get them and build inside a shell that has them:"
    else
      say "on $(distro_name), run:"
    fi
    say "  $(manager_install "$(printf '%s\n' "$line" | cut -d '|' -f 2 | tr -d ' ')" $(say_build_packages "$line"))"
  else
    say "install them with your package manager"
  fi
  say "then run this installer again."
  exit 1
}

# A Rust toolchain of 1.88 or newer: the one here, or rustup's.
ensure_rust() {
  local version
  if command -v cargo >/dev/null 2>&1 && command -v rustc >/dev/null 2>&1; then
    version="$(rustc --version | awk '{ print $2 }')"
    if awk -v a="$version" -v x="$RUST_MIN_MAJOR.$RUST_MIN_MINOR" 'BEGIN { split(a, A, "."); split(x, X, "."); exit !(A[1] > X[1] || (A[1] == X[1] && A[2] >= X[2])) }'; then
      return 0
    fi
    say "the Rust here ($version) is older than $RUST_MIN_MAJOR.$RUST_MIN_MINOR"
  else
    say "no Rust toolchain here"
  fi
  say "installing one with rustup: about 2 minutes, into ~/.rustup and ~/.cargo, no sudo"
  fetch https://sh.rustup.rs "$WORK/rustup-init.sh" || die "could not download rustup. Install Rust 1.88 or newer yourself, then run this again"
  sh "$WORK/rustup-init.sh" -y --profile minimal --no-modify-path
  export PATH="$HOME/.cargo/bin:$PATH"
  command -v cargo >/dev/null 2>&1 || die "rustup did not put cargo into ~/.cargo/bin"
  RUSTUP_INSTALLED=1
}

# The source tree: the checkout this script is part of, or the branch's archive.
source_tree() {
  local dir="$WORK/source" url
  if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/../Cargo.toml" ]; then
    printf '%s\n' "$(dirname "$SCRIPT_DIR")"
    return 0
  fi
  url="${WINGSUIT_SOURCE_URL:-}"
  if [ -z "$url" ]; then
    if [ -n "$VERSION" ]; then
      url="https://github.com/$REPO/archive/refs/tags/$VERSION.tar.gz"
    else
      url="https://github.com/$REPO/archive/refs/heads/$BRANCH.tar.gz"
    fi
  fi
  say "downloading the sources"
  mkdir -p "$dir"
  fetch "$url" "$WORK/source.tar.gz" || die "could not download the sources from $url"
  tar -xzf "$WORK/source.tar.gz" -C "$dir" --strip-components=1
  printf '%s\n' "$dir"
}

build_from_source() {
  local src
  say "building from source: about 10 to 30 minutes on a recent machine, longer on an older one"
  check_build_deps
  ensure_rust
  src="$(source_tree)"
  mkdir -p "$STAGING"
  say "compiling wingsuit"
  cargo install --locked --root "$STAGING" --path "$src/crates/wingsuit"
  say "compiling the chat window"
  cargo install --locked --root "$STAGING" --path "$src/crates/wingsuit-chat"
  [ -x "$STAGING/bin/wingsuit" ] && [ -x "$STAGING/bin/wingsuit-chat" ] || die "the build did not produce both binaries"
  mkdir -p "$STAGING/share/icons/hicolor"
  cp "$src/packaging/wingsuit-chat.desktop" "$STAGING/share/wingsuit-chat.desktop"
  for size in 128 256 512 1024; do
    mkdir -p "$STAGING/share/icons/hicolor/${size}x${size}/apps"
    cp "$src/assets/icon-$size.png" "$STAGING/share/icons/hicolor/${size}x${size}/apps/wingsuit.png"
  done
}

# Puts the new files where the old ones were, in one move, keeping an unpacked
# llama.cpp that the wizard put next to the binaries.
install_files() {
  local kept=""
  rm -rf "$OPT.new" "$OPT.old"
  mv "$STAGING" "$OPT.new"
  if [ -d "$OPT" ]; then
    if [ -d "$OPT/llama.cpp" ] && [ ! -e "$OPT.new/llama.cpp" ]; then
      mv "$OPT/llama.cpp" "$OPT.new/llama.cpp"
    fi
    mv "$OPT" "$OPT.old"
  fi
  mv "$OPT.new" "$OPT"
  rm -rf "$OPT.old"
  mkdir -p "$BIN"
  for binary in wingsuit wingsuit-chat; do
    if [ -e "$BIN/$binary" ] && [ ! -L "$BIN/$binary" ]; then
      say "replacing the file $BIN/$binary that was there before"
      rm -f "$BIN/$binary"
    fi
    ln -sfn "../opt/wingsuit/bin/$binary" "$BIN/$binary"
  done
  # A copy of this installer, so "uninstall" is one line for the user.
  if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/install.sh" ]; then
    cp "$SCRIPT_DIR/install.sh" "$OPT/install.sh"
  else
    fetch "$SELF_URL" "$OPT/install.sh" 2>/dev/null || rm -f "$OPT/install.sh"
  fi
  say "commands: $WINGSUIT and $BIN/wingsuit-chat"
  "$WINGSUIT" --version >/dev/null 2>&1 || die "$WINGSUIT does not run here. Build from source: add --from-source"
}

desktop_integration() {
  local size template="$OPT/share/wingsuit-chat.desktop"
  [ -f "$template" ] || template="$OPT/share/wingsuit-chat.desktop"
  mkdir -p "$DATA/applications"
  write_entry "$template" "$DATA/applications/wingsuit-chat.desktop" 644
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DATA/applications" 2>/dev/null || true
  for size in 128 256 512 1024; do
    mkdir -p "$DATA/icons/hicolor/${size}x${size}/apps"
    if [ -f "$OPT/share/icons/hicolor/${size}x${size}/apps/wingsuit.png" ]; then
      cp "$OPT/share/icons/hicolor/${size}x${size}/apps/wingsuit.png" "$DATA/icons/hicolor/${size}x${size}/apps/wingsuit.png"
    fi
  done
  say "$(tilde "$DATA/applications/wingsuit-chat.desktop")"
  if [ -n "$DESKTOP_DIR" ] && [ "$DESKTOP_SHORTCUT" != 0 ]; then
    # Executable, and marked trusted the way GNOME and Plasma want a launcher
    # on the desktop to be before they run it without asking.
    write_entry "$template" "$DESKTOP_DIR/wingsuit-chat.desktop" 755
    if command -v gio >/dev/null 2>&1; then
      gio set "$DESKTOP_DIR/wingsuit-chat.desktop" metadata::trusted true >/dev/null 2>&1 || true
    fi
    say "$(tilde "$DESKTOP_DIR/wingsuit-chat.desktop")"
  elif [ -n "$DESKTOP_DIR" ] && [ -e "$DESKTOP_DIR/wingsuit-chat.desktop" ]; then
    rm -f "$DESKTOP_DIR/wingsuit-chat.desktop"
  fi
  if [ "$AUTOSTART" = 1 ]; then
    mkdir -p "$CONFIG/autostart"
    write_autostart "$CONFIG/autostart/wingsuit-chat.desktop"
    say "$(tilde "$CONFIG/autostart/wingsuit-chat.desktop")"
  elif [ -e "$CONFIG/autostart/wingsuit-chat.desktop" ]; then
    rm -f "$CONFIG/autostart/wingsuit-chat.desktop"
  fi
}

write_autostart() {
  local target="$1" exec
  exec="$(exec_word "$WINGSUIT")"
  mkdir -p "$(dirname "$target")"
  cat > "$target.new" <<EOF
[Desktop Entry]
Type=Application
Name=wingsuit
Comment=Start the wingsuit chat window when you log in
Exec=$exec chat
Icon=wingsuit
Terminal=false
StartupWMClass=wingsuit-chat
X-GNOME-Autostart-enabled=true
EOF
  chmod 644 "$target.new"
  mv "$target.new" "$target"
}

path_hint() {
  local line file shell="${SHELL##*/}"
  case ":$PATH:" in
    *":$BIN:"*) return 0 ;;
  esac
  line="export PATH=\"$BIN:\$PATH\""
  case "$shell" in
    zsh) file="~/.zshrc" ;;
    fish) line="fish_add_path $BIN"; file="~/.config/fish/config.fish" ;;
    *) file="~/.bashrc" ;;
  esac
  say "$(tilde "$BIN") is not on your PATH yet. Add this line to $file and open a new terminal:"
  say "  $line"
}

run_onboard() {
  local args=() code
  if [ "$ASSUME_YES" = 1 ]; then
    args+=(--yes)
  elif ! tty_available; then
    say "no terminal to ask on: taking every default"
    args+=(--yes)
  fi
  [ "$DESKTOP_SHORTCUT" = 1 ] && args+=(--desktop-shortcut)
  [ "$DESKTOP_SHORTCUT" = 0 ] && args+=(--no-desktop-shortcut)
  [ "$AUTOSTART" = 1 ] && args+=(--autostart)
  [ "$AUTOSTART" = 0 ] && args+=(--no-autostart)
  code=0
  if tty_available; then
    "$WINGSUIT" onboard ${args[@]+"${args[@]}"} </dev/tty || code=$?
  else
    "$WINGSUIT" onboard ${args[@]+"${args[@]}"} </dev/null || code=$?
  fi
  if [ "$code" = 3 ]; then
    say "wingsuit is installed. The setup stopped because this desktop is not supported yet."
    return "$code"
  fi
  if [ "$code" != 0 ]; then
    say "the setup did not finish. Run it again from a terminal: wingsuit onboard"
    return "$code"
  fi
}

launch() {
  if [ -z "${WAYLAND_DISPLAY:-}" ] && [ -z "${DISPLAY:-}" ]; then
    say "no graphical session here. Start it from your desktop with: wingsuit chat"
    return 0
  fi
  if command -v setsid >/dev/null 2>&1; then
    setsid -f "$WINGSUIT" chat </dev/null >/dev/null 2>&1 || true
  else
    nohup "$WINGSUIT" chat </dev/null >/dev/null 2>&1 &
  fi
  say "from now on, from any terminal: wingsuit chat"
}

# ---- What is printed for a distribution, for the test that holds the two
# ---- tables together: the manager and the build command.

print_hints() {
  local line manager
  line="$(distro_line || true)"
  manager="$(manager_of)"
  if [ -z "$manager" ]; then
    printf 'manager=none\n'
    return 0
  fi
  printf 'manager=%s\n' "$manager"
  if [ -n "$line" ]; then
    manager_install "$manager" $(say_build_packages "$line")
  fi
}

# ---- Main -------------------------------------------------------------------

main() {
  local code
  SCRIPT_DIR="$(script_dir)"
  UNAME_M="$(uname -m)"
  ARCH="$(detect_arch)"
  LIBC="$(detect_libc)"
  paths
  if [ "$MODE" = hints ]; then
    print_hints
    return 0
  fi
  if [ "$UNINSTALL" = 1 ]; then
    uninstall
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    plan
    return 0
  fi
  check_system
  WORK="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-install.XXXXXX")"
  STAGING="$WORK/staging"
  trap 'rm -rf "$WORK"' EXIT
  printf 'wingsuit installer: %s, %s, %s. Into your home directory, no sudo.\n' "$(distro_name)" "$ARCH" "$(libc_name "$LIBC")"

  step 1 "Getting wingsuit"
  if [ "$FROM_SOURCE" = 0 ]; then
    if get_release; then
      :
    else
      code=$?
      [ "$code" != 2 ] || exit 1
      build_from_source
    fi
  else
    build_from_source
  fi

  step 2 "Installing into $(tilde "$PREFIX")"
  install_files

  step 3 "Applications menu, icon and desktop launcher"
  desktop_integration

  path_hint
  [ -z "${RUSTUP_INSTALLED:-}" ] || say "Rust was installed with rustup: add ~/.cargo/bin to your PATH to use it yourself"

  if [ "$ONBOARD" = 1 ]; then
    step 4 "Setup"
    run_onboard || exit "$?"
  fi

  if [ "$LAUNCH" = 1 ] && [ "$ONBOARD" = 1 ]; then
    step 5 "Starting the chat window"
    launch
  fi
}

main
