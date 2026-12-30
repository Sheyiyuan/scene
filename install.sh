#!/usr/bin/env bash
set -euo pipefail

# Scene installer and uninstaller for Linux Wayland desktops.
# Supports user-local installs (--user), system-wide installs (--system) for
# zero-prompt KDE Plasma 6 static screenshots, and staged prefix installs (--prefix).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_ID="com.sheyiyuan.scene"
BINARY_NAME="scene"
SERVICE_NAME="scene.service"
DESKTOP_SRC="${SCRIPT_DIR}/assets/${APP_ID}.desktop"
ICON_SRC="${SCRIPT_DIR}/assets/scene.svg"
SERVICE_SRC="${SCRIPT_DIR}/packaging/${SERVICE_NAME}"

MODE="user"
PREFIX=""
BUILD_OCR=0
NO_BUILD=0
ENABLE_SERVICE=0
UNINSTALL=0
DESTDIR="${DESTDIR:-}"
TMPDIR_WORK=""

cleanup() {
    if [[ -n "${TMPDIR_WORK}" && -d "${TMPDIR_WORK}" ]]; then
        rm -rf "${TMPDIR_WORK}"
    fi
}
trap cleanup EXIT

usage() {
    cat <<'EOF'
Usage: ./install.sh [OPTIONS]

Install or uninstall Scene (Wayland screenshot, scroll capture, recording,
pinning, annotation, and offline OCR/QR tool).

Install modes (mutually exclusive):
  --user            Install to user-local directories (default):
                      ~/.local/bin/scene
                      ${XDG_DATA_HOME:-~/.local/share}/applications/com.sheyiyuan.scene.desktop
                      ${XDG_DATA_HOME:-~/.local/share}/icons/hicolor/scalable/apps/com.sheyiyuan.scene.svg
                      ${XDG_CONFIG_HOME:-~/.config}/systemd/user/scene.service
  --system          Install binary, desktop entry, and icon system-wide
                    (/usr/local/bin and /usr/share) using sudo if needed, plus
                    a systemd --user service for the invoking user. Required
                    for zero-prompt KDE Plasma 6 KWin.ScreenShot2 capture.
  --prefix <dir>    Install all files under a custom prefix directory
                    (<dir>/bin, <dir>/share/..., <dir>/lib/systemd/user)
                    without touching /usr or user systemd state.

Build & service options:
  --ocr             Build with optional offline PaddleOCR support
                    (`cargo build --release --features ocr`).
  --no-build        Install an existing pre-built binary (./scene or
                    target/release/scene) without running cargo. When run from
                    a pre-built release archive (no Cargo.toml), ./scene is
                    detected and used automatically.
  --enable-service  Reload systemd --user and enable/start scene.service.
  --uninstall       Remove installed files (and disable scene.service if active).
  -h, --help        Show this help message and exit.

Environment:
  DESTDIR           Optional staging root prepended to filesystem destination
                    paths while keeping Exec/ExecStart pointed at the target prefix.
EOF
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

# Parse command-line arguments.
while [[ $# -gt 0 ]]; do
    case "$1" in
        --user)
            MODE="user"
            shift
            ;;
        --system)
            MODE="system"
            shift
            ;;
        --prefix)
            [[ $# -ge 2 && -n "$2" ]] || die "--prefix requires a directory argument"
            MODE="prefix"
            PREFIX="${2%/}"
            shift 2
            ;;
        --prefix=*)
            PREFIX="${1#--prefix=}"
            PREFIX="${PREFIX%/}"
            [[ -n "$PREFIX" ]] || die "--prefix requires a non-empty directory argument"
            MODE="prefix"
            shift
            ;;
        --ocr)
            BUILD_OCR=1
            shift
            ;;
        --no-build)
            NO_BUILD=1
            shift
            ;;
        --enable-service)
            ENABLE_SERVICE=1
            shift
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1 (run './install.sh --help' for usage)"
            ;;
    esac
done

# Resolve the invoking user's home and XDG directories (SUDO_USER aware).
resolve_invoking_user_dirs() {
    if [[ "${EUID}" -eq 0 && -n "${SUDO_USER:-}" && "${SUDO_USER}" != "root" ]]; then
        INVOKING_USER="${SUDO_USER}"
        if command -v getent >/dev/null 2>&1; then
            INVOKING_HOME="$(getent passwd "${SUDO_USER}" | cut -d: -f6)"
        else
            INVOKING_HOME="$(awk -F: -v u="${SUDO_USER}" '$1 == u { print $6 }' /etc/passwd)"
        fi
        [[ -n "${INVOKING_HOME}" ]] || die "failed to resolve home directory for SUDO_USER=${SUDO_USER}"
        USER_CONFIG_HOME="${INVOKING_HOME}/.config"
        USER_DATA_HOME="${INVOKING_HOME}/.local/share"
    else
        INVOKING_USER="$(id -un)"
        INVOKING_HOME="${HOME}"
        USER_CONFIG_HOME="${XDG_CONFIG_HOME:-${HOME}/.config}"
        USER_DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"
    fi
}

resolve_invoking_user_dirs

# Compute install directories based on mode.
NEED_SUDO=0
case "${MODE}" in
    user)
        BINDIR="${INVOKING_HOME}/.local/bin"
        DESKTOP_DIR="${USER_DATA_HOME}/applications"
        ICON_THEME_DIR="${USER_DATA_HOME}/icons/hicolor"
        ICON_DIR="${ICON_THEME_DIR}/scalable/apps"
        SYSTEMD_USER_DIR="${USER_CONFIG_HOME}/systemd/user"
        ;;
    system)
        BINDIR="/usr/local/bin"
        DESKTOP_DIR="/usr/share/applications"
        ICON_THEME_DIR="/usr/share/icons/hicolor"
        ICON_DIR="${ICON_THEME_DIR}/scalable/apps"
        SYSTEMD_USER_DIR="${USER_CONFIG_HOME}/systemd/user"
        if [[ "${EUID}" -ne 0 && -z "${DESTDIR}" ]]; then
            NEED_SUDO=1
        fi
        ;;
    prefix)
        BINDIR="${PREFIX}/bin"
        DESKTOP_DIR="${PREFIX}/share/applications"
        ICON_THEME_DIR="${PREFIX}/share/icons/hicolor"
        ICON_DIR="${ICON_THEME_DIR}/scalable/apps"
        SYSTEMD_USER_DIR="${PREFIX}/lib/systemd/user"
        ;;
esac

# Run a command with sudo when system installation requires privilege escalation.
run_sys() {
    if [[ "${NEED_SUDO}" -eq 1 ]]; then
        sudo "$@"
    else
        "$@"
    fi
}

# Escape replacement text for sed using `|` as delimiter.
sed_escape() {
    printf '%s' "$1" | sed -e 's/[&|\\]/\\&/g'
}

# Render desktop entry with absolute binary paths so desktop launchers and
# KWin's /proc/<pid>/exe trust matcher resolve the installed executable reliably.
render_desktop() {
    local output="$1"
    local escaped_bin
    escaped_bin="$(sed_escape "${BINDIR}/${BINARY_NAME}")"
    sed -e "s|^Exec=${BINARY_NAME} |Exec=${escaped_bin} |" "${DESKTOP_SRC}" > "${output}"
}

# Render systemd user unit with @BINDIR@ substituted.
render_service() {
    local output="$1"
    local escaped_bindir
    escaped_bindir="$(sed_escape "${BINDIR}")"
    sed -e "s|@BINDIR@|${escaped_bindir}|g" "${SERVICE_SRC}" > "${output}"
}

# Best-effort refresh of freedesktop desktop-entry and icon caches.
refresh_caches() {
    if [[ -n "${DESTDIR}" ]]; then
        return 0
    fi
    if command -v update-desktop-database >/dev/null 2>&1 && [[ -d "${DESKTOP_DIR}" ]]; then
        run_sys update-desktop-database -q "${DESKTOP_DIR}" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -d "${ICON_THEME_DIR}" ]]; then
        run_sys gtk-update-icon-cache -q -f -t "${ICON_THEME_DIR}" >/dev/null 2>&1 || true
    fi
}

# Install the user systemd unit, preserving invoking user ownership if run via sudo.
install_service_file() {
    local rendered="$1"
    local dest_dir="${DESTDIR}${SYSTEMD_USER_DIR}"
    local dest_file="${dest_dir}/${SERVICE_NAME}"

    if [[ "${MODE}" == "prefix" ]]; then
        install -Dm644 "${rendered}" "${dest_file}"
    elif [[ "${EUID}" -eq 0 && -n "${SUDO_USER:-}" && "${SUDO_USER}" != "root" && -z "${DESTDIR}" ]]; then
        install -d "${dest_dir}"
        install -m644 "${rendered}" "${dest_file}"
        chown "${SUDO_USER}:" "${dest_dir}" "${dest_file}" 2>/dev/null || true
    else
        install -Dm644 "${rendered}" "${dest_file}"
    fi
}

remove_service_file() {
    local dest_file="${DESTDIR}${SYSTEMD_USER_DIR}/${SERVICE_NAME}"
    if [[ -e "${dest_file}" || -L "${dest_file}" ]]; then
        rm -f "${dest_file}"
        printf 'Removed %s\n' "${dest_file}"
    fi
}

enable_user_service() {
    if [[ "${MODE}" == "prefix" || -n "${DESTDIR}" ]]; then
        printf 'Skipping --enable-service for staged/prefix installation.\n'
        return 0
    fi
    if ! command -v systemctl >/dev/null 2>&1; then
        printf 'Warning: systemctl not found; skipping --enable-service.\n' >&2
        return 0
    fi
    if [[ "${EUID}" -eq 0 && -n "${SUDO_USER:-}" && "${SUDO_USER}" != "root" ]]; then
        printf 'Note: run as %s to enable the user service:\n' "${SUDO_USER}"
        printf '  systemctl --user daemon-reload && systemctl --user enable --now %s\n' "${SERVICE_NAME}"
        return 0
    fi
    systemctl --user daemon-reload
    systemctl --user enable --now "${SERVICE_NAME}"
    printf 'Enabled and started %s\n' "${SERVICE_NAME}"
}

disable_user_service() {
    if [[ "${MODE}" == "prefix" || -n "${DESTDIR}" ]]; then
        return 0
    fi
    if ! command -v systemctl >/dev/null 2>&1; then
        return 0
    fi
    if [[ "${EUID}" -eq 0 && -n "${SUDO_USER:-}" && "${SUDO_USER}" != "root" ]]; then
        return 0
    fi
    if systemctl --user is-enabled "${SERVICE_NAME}" >/dev/null 2>&1 || \
       systemctl --user is-active "${SERVICE_NAME}" >/dev/null 2>&1; then
        systemctl --user disable --now "${SERVICE_NAME}" >/dev/null 2>&1 || true
        printf 'Disabled %s\n' "${SERVICE_NAME}"
    fi
}

do_uninstall() {
    local bin_target="${DESTDIR}${BINDIR}/${BINARY_NAME}"
    local desktop_target="${DESTDIR}${DESKTOP_DIR}/${APP_ID}.desktop"
    local icon_target="${DESTDIR}${ICON_DIR}/${APP_ID}.svg"

    disable_user_service

    if [[ -e "${bin_target}" || -L "${bin_target}" ]]; then
        run_sys rm -f "${bin_target}"
        printf 'Removed %s\n' "${bin_target}"
    fi
    if [[ -e "${desktop_target}" || -L "${desktop_target}" ]]; then
        run_sys rm -f "${desktop_target}"
        printf 'Removed %s\n' "${desktop_target}"
    fi
    if [[ -e "${icon_target}" || -L "${icon_target}" ]]; then
        run_sys rm -f "${icon_target}"
        printf 'Removed %s\n' "${icon_target}"
    fi

    remove_service_file

    if [[ "${MODE}" != "prefix" && -z "${DESTDIR}" && "${EUID}" -ne 0 ]] && command -v systemctl >/dev/null 2>&1; then
        systemctl --user daemon-reload >/dev/null 2>&1 || true
    fi

    refresh_caches
    printf 'Scene uninstall complete (%s mode).\n' "${MODE}"
}

do_install() {
    [[ -f "${DESKTOP_SRC}" ]] || die "missing desktop file template: ${DESKTOP_SRC}"
    [[ -f "${ICON_SRC}" ]] || die "missing icon asset: ${ICON_SRC}"
    [[ -f "${SERVICE_SRC}" ]] || die "missing systemd service template: ${SERVICE_SRC}"

    local bundled_bin="${SCRIPT_DIR}/${BINARY_NAME}"
    local target_bin="${SCRIPT_DIR}/target/release/${BINARY_NAME}"
    local binary_src=""

    if [[ -x "${bundled_bin}" && ( "${NO_BUILD}" -eq 1 || ! -f "${SCRIPT_DIR}/Cargo.toml" ) ]]; then
        binary_src="${bundled_bin}"
        printf 'Using pre-built binary: %s\n' "${binary_src}"
        if [[ "${BUILD_OCR}" -eq 1 ]]; then
            printf 'Note: using bundled pre-built binary (--ocr build flag ignored).\n'
        fi
    elif [[ "${NO_BUILD}" -eq 1 ]]; then
        if [[ -x "${target_bin}" ]]; then
            binary_src="${target_bin}"
        else
            die "pre-built binary not found or not executable: ${bundled_bin} or ${target_bin} (build first or omit --no-build)"
        fi
    else
        [[ -f "${SCRIPT_DIR}/Cargo.toml" ]] || die "Cargo.toml not found in ${SCRIPT_DIR} and no pre-built ${BINARY_NAME} binary alongside install.sh"
        command -v cargo >/dev/null 2>&1 || die "cargo not found in PATH"
        local cargo_args=(build --release)
        if [[ "${BUILD_OCR}" -eq 1 ]]; then
            cargo_args+=(--features ocr)
            printf 'Building Scene (release + offline OCR)...\n'
        else
            printf 'Building Scene (release)...\n'
        fi
        (cd "${SCRIPT_DIR}" && cargo "${cargo_args[@]}")
        binary_src="${target_bin}"
    fi

    TMPDIR_WORK="$(mktemp -d)"

    local rendered_desktop="${TMPDIR_WORK}/${APP_ID}.desktop"
    local rendered_service="${TMPDIR_WORK}/${SERVICE_NAME}"
    render_desktop "${rendered_desktop}"
    render_service "${rendered_service}"

    local bin_target="${DESTDIR}${BINDIR}/${BINARY_NAME}"
    local desktop_target="${DESTDIR}${DESKTOP_DIR}/${APP_ID}.desktop"
    local icon_target="${DESTDIR}${ICON_DIR}/${APP_ID}.svg"

    run_sys install -Dm755 "${binary_src}" "${bin_target}"
    run_sys install -Dm644 "${rendered_desktop}" "${desktop_target}"
    run_sys install -Dm644 "${ICON_SRC}" "${icon_target}"
    install_service_file "${rendered_service}"

    refresh_caches

    printf 'Installed Scene (%s mode):\n' "${MODE}"
    printf '  Binary:  %s\n' "${bin_target}"
    printf '  Desktop: %s\n' "${desktop_target}"
    printf '  Icon:    %s\n' "${icon_target}"
    printf '  Service: %s\n' "${DESTDIR}${SYSTEMD_USER_DIR}/${SERVICE_NAME}"

    if [[ "${ENABLE_SERVICE}" -eq 1 ]]; then
        enable_user_service
    fi

    if [[ "${MODE}" == "user" ]]; then
        printf 'Tip: run `./install.sh --system` to install into /usr/share/applications/ and enable zero-prompt KDE Plasma 6 static screenshots (org.kde.KWin.ScreenShot2).\n'
    fi
}

if [[ "${UNINSTALL}" -eq 1 ]]; then
    do_uninstall
else
    do_install
fi
