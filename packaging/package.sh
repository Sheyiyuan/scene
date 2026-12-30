#!/usr/bin/env bash
set -euo pipefail

# Build and package Scene release archives (standard and/or offline OCR variants).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

VARIANT="all"
VERSION=""
ARCH="$(uname -m)"
OUT_DIR="${REPO_ROOT}/dist"
OFFLINE=0
NO_STRIP=0
STAGING_ROOT=""

cleanup() {
    if [[ -n "${STAGING_ROOT}" && -d "${STAGING_ROOT}" ]]; then
        rm -rf "${STAGING_ROOT}"
    fi
}
trap cleanup EXIT

usage() {
    cat <<'EOF'
Usage: ./packaging/package.sh [OPTIONS]

Build and package Scene release tarballs for Linux.

Options:
  --variant <standard|ocr|all>  Build variant to package (default: all)
  --version <ver>               Release version tag (default: v<Cargo.toml version>)
  --arch <arch>                 Target architecture label (default: uname -m)
  --out-dir <dir>               Output directory for tarballs & checksums (default: ./dist)
  --offline                     Pass --offline to cargo build
  --no-strip                    Skip stripping debug symbols from staged binary
  -h, --help                    Show this help message and exit
EOF
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

read_cargo_version() {
    awk '
        /^\[package\]/ { in_pkg = 1; next }
        /^\[/ { in_pkg = 0 }
        in_pkg && /^version[[:space:]]*=[[:space:]]*"/ {
            sub(/^version[[:space:]]*=[[:space:]]*"/, "")
            sub(/".*$/, "")
            print
            exit
        }
    ' "${REPO_ROOT}/Cargo.toml"
}

format_size() {
    local bytes="$1"
    if command -v numfmt >/dev/null 2>&1; then
        numfmt --to=iec --suffix=B --format='%.2f' "${bytes}"
    else
        printf '%dB' "${bytes}"
    fi
}

file_size_bytes() {
    stat -c '%s' "$1" 2>/dev/null || wc -c < "$1" | tr -d ' '
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --variant)
            [[ $# -ge 2 && -n "$2" ]] || die "--variant requires an argument (standard|ocr|all)"
            VARIANT="$2"
            shift 2
            ;;
        --variant=*)
            VARIANT="${1#--variant=}"
            shift
            ;;
        --version)
            [[ $# -ge 2 && -n "$2" ]] || die "--version requires an argument"
            VERSION="$2"
            shift 2
            ;;
        --version=*)
            VERSION="${1#--version=}"
            shift
            ;;
        --arch)
            [[ $# -ge 2 && -n "$2" ]] || die "--arch requires an argument"
            ARCH="$2"
            shift 2
            ;;
        --arch=*)
            ARCH="${1#--arch=}"
            shift
            ;;
        --out-dir)
            [[ $# -ge 2 && -n "$2" ]] || die "--out-dir requires a directory argument"
            OUT_DIR="$2"
            shift 2
            ;;
        --out-dir=*)
            OUT_DIR="${1#--out-dir=}"
            shift
            ;;
        --offline)
            OFFLINE=1
            shift
            ;;
        --no-strip)
            NO_STRIP=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1 (run './packaging/package.sh --help' for usage)"
            ;;
    esac
done

case "${VARIANT}" in
    standard|ocr|all)
        ;;
    *)
        die "invalid --variant '${VARIANT}': expected standard, ocr, or all"
        ;;
esac

if [[ -z "${VERSION}" ]]; then
    cargo_ver="$(read_cargo_version)"
    [[ -n "${cargo_ver}" ]] || die "failed to read version from ${REPO_ROOT}/Cargo.toml"
    VERSION="v${cargo_ver}"
fi

command -v cargo >/dev/null 2>&1 || die "cargo not found in PATH"
command -v tar >/dev/null 2>&1 || die "tar not found in PATH"
command -v gzip >/dev/null 2>&1 || die "gzip not found in PATH"
command -v sha256sum >/dev/null 2>&1 || die "sha256sum not found in PATH"

mkdir -p "${OUT_DIR}"
OUT_DIR="$(cd "${OUT_DIR}" && pwd)"
STAGING_ROOT="$(mktemp -d)"

# Verify required static assets exist before starting builds.
required_files=(
    "install.sh"
    "assets/com.sheyiyuan.scene.desktop"
    "assets/scene.svg"
    "packaging/scene.service"
    "README.md"
    "README_EN.md"
    "CHANGELOG.md"
)
for rel in "${required_files[@]}"; do
    [[ -f "${REPO_ROOT}/${rel}" ]] || die "missing required release file: ${REPO_ROOT}/${rel}"
done

TAR_DETERMINISTIC_ARGS=()
if tar --help 2>/dev/null | grep -q -- '--sort='; then
    TAR_DETERMINISTIC_ARGS+=(--sort=name --owner=0 --group=0 --numeric-owner)
    if [[ -n "${SOURCE_DATE_EPOCH:-}" ]]; then
        TAR_DETERMINISTIC_ARGS+=(--mtime="@${SOURCE_DATE_EPOCH}")
    fi
fi

SUMMARY_ROWS=()
GENERATED_SHA_FILES=()

package_variant() {
    local variant="$1"
    local suffix=""
    local cargo_args=(build --release)

    if [[ "${variant}" == "ocr" ]]; then
        suffix="-ocr"
        cargo_args+=(--features ocr)
    fi
    if [[ "${OFFLINE}" -eq 1 ]]; then
        cargo_args+=(--offline)
    fi

    local bundle_name="scene-${VERSION}-linux-${ARCH}${suffix}"
    local stage_dir="${STAGING_ROOT}/${bundle_name}"
    local archive_name="${bundle_name}.tar.gz"
    local archive_path="${OUT_DIR}/${archive_name}"
    local sha_name="${archive_name}.sha256"

    printf '==> Building variant: %s (%s)\n' "${variant}" "${bundle_name}"
    (cd "${REPO_ROOT}" && cargo "${cargo_args[@]}")

    local built_bin="${REPO_ROOT}/target/release/scene"
    [[ -x "${built_bin}" ]] || die "built binary missing or not executable: ${built_bin}"

    rm -rf "${stage_dir}"
    mkdir -p "${stage_dir}"

    install -Dm755 "${built_bin}" "${stage_dir}/scene"
    if [[ "${NO_STRIP}" -eq 0 ]] && command -v strip >/dev/null 2>&1; then
        strip "${stage_dir}/scene" || true
    fi

    install -Dm755 "${REPO_ROOT}/install.sh" "${stage_dir}/install.sh"
    install -Dm644 "${REPO_ROOT}/assets/com.sheyiyuan.scene.desktop" "${stage_dir}/assets/com.sheyiyuan.scene.desktop"
    install -Dm644 "${REPO_ROOT}/assets/scene.svg" "${stage_dir}/assets/scene.svg"
    install -Dm644 "${REPO_ROOT}/packaging/scene.service" "${stage_dir}/packaging/scene.service"
    install -Dm644 "${REPO_ROOT}/README.md" "${stage_dir}/README.md"
    install -Dm644 "${REPO_ROOT}/README_EN.md" "${stage_dir}/README_EN.md"
    install -Dm644 "${REPO_ROOT}/CHANGELOG.md" "${stage_dir}/CHANGELOG.md"
    if [[ -f "${REPO_ROOT}/LICENSE" ]]; then
        install -Dm644 "${REPO_ROOT}/LICENSE" "${stage_dir}/LICENSE"
    fi

    tar "${TAR_DETERMINISTIC_ARGS[@]}" -C "${STAGING_ROOT}" -cf - "${bundle_name}" | gzip -n > "${archive_path}"
    (cd "${OUT_DIR}" && sha256sum "${archive_name}" > "${sha_name}")

    local bin_size archive_size sha_hash
    bin_size="$(format_size "$(file_size_bytes "${stage_dir}/scene")")"
    archive_size="$(format_size "$(file_size_bytes "${archive_path}")")"
    sha_hash="$(awk '{ print $1 }' "${OUT_DIR}/${sha_name}")"

    GENERATED_SHA_FILES+=("${sha_name}")
    SUMMARY_ROWS+=("${variant}|${archive_path}|${bin_size}|${archive_size}|${sha_hash}")
}

if [[ "${VARIANT}" == "all" ]]; then
    package_variant "standard"
    package_variant "ocr"
    (
        cd "${OUT_DIR}"
        cat "${GENERATED_SHA_FILES[@]}" | LC_ALL=C sort -k2 > SHA256SUMS.txt
    )
else
    package_variant "${VARIANT}"
fi

printf '\nRelease packaging summary:\n'
printf '%-10s %-58s %-10s %-10s %s\n' "VARIANT" "ARCHIVE" "BINARY" "ARCHIVE" "SHA256"
printf '%-10s %-58s %-10s %-10s %s\n' "-------" "-------" "------" "-------" "------"
for row in "${SUMMARY_ROWS[@]}"; do
    IFS='|' read -r r_variant r_archive r_bin r_arc r_sha <<< "${row}"
    printf '%-10s %-58s %-10s %-10s %s\n' "${r_variant}" "${r_archive}" "${r_bin}" "${r_arc}" "${r_sha}"
done

if [[ "${VARIANT}" == "all" ]]; then
    printf '\nCombined checksums: %s/SHA256SUMS.txt\n' "${OUT_DIR}"
fi
