#!/usr/bin/env python3
"""Reproducible HarfBuzz font subsetting script for Scene's embedded UI font.

Uses the system `libharfbuzz.so.0` and `libharfbuzz-subset.so.0` via `ctypes`
(zero extra Python packages required) to extract a compact TTF subset containing:
- All printable ASCII characters (0x20..=0x7E)
- Common UI punctuation, math/unit symbols, and arrows
- Every non-ASCII character discovered across `src/**/*.rs`
- Extra curated UI vocabulary for font picker, M3 scroll capture, and M4 OCR/QR/record
"""

from __future__ import annotations

import argparse
import ctypes
import glob
import os
import re
import sys
from pathlib import Path

EXTRA_UI_CHARS = (
    # Inline typographic punctuation and unit symbols (UI icons are rendered via Lucide SVGs)
    "×÷±°·…—–「」『』【】（）()《》〈〉、，。：；？！“”‘’％‰"
    # UI, font picker, config, M3 scroll capture, M4 OCR/QR/record vocabulary
    "默认系统字体搜索筛选最近使用常用无衬线等宽衬线未找到匹配结果清空输入名称"
    "贴图批注截图录屏滚动长截图识别文字二维码复制保存另存为关闭取消完成确认退出"
    "撤销重做删除清空隐藏显示穿透解除折叠展开翻转重置缩放延时全屏窗口区域选区"
    "选择矩形椭圆直线箭头画笔荧光笔序号马赛克放大镜吸管颜色描边填充关联断开"
    "粗细透明边透填透字号倍率倍率标预览实时自动手动停止暂停继续开始进度帧率"
    "快捷键配置文件自定义路径历史记录恢复上一张成功失败错误警告提示像素坐标"
    "浅色深色居中左对齐右对齐加粗斜体下划线无描边无填充高精快速离线模型加载中"
)


def collect_codepoints(src_dir: Path) -> set[int]:
    cps: set[int] = set(range(0x20, 0x7F))
    for ch in EXTRA_UI_CHARS:
        if not ch.isspace():
            cps.add(ord(ch))

    # Harvest all non-ASCII characters appearing inside Rust source files (labels, tooltips, menus).
    for path in sorted(glob.glob(str(src_dir / "**" / "*.rs"), recursive=True)):
        text = Path(path).read_text(encoding="utf-8", errors="ignore")
        # Extract string literals (simple double-quoted strings, sufficient for UI labels)
        for m in re.finditer(r'"((?:[^"\\]|\\.)*)"', text):
            for ch in m.group(1):
                if ord(ch) >= 0x80 and not ch.isspace():
                    cps.add(ord(ch))
    return cps


def subset_font(src_font: Path, dst_font: Path, codepoints: set[int]) -> int:
    hb = ctypes.CDLL("libharfbuzz.so.0")
    hbs = ctypes.CDLL("libharfbuzz-subset.so.0")

    hb.hb_blob_create_from_file.argtypes = [ctypes.c_char_p]
    hb.hb_blob_create_from_file.restype = ctypes.c_void_p
    hb.hb_face_create.argtypes = [ctypes.c_void_p, ctypes.c_uint]
    hb.hb_face_create.restype = ctypes.c_void_p
    hb.hb_face_reference_blob.argtypes = [ctypes.c_void_p]
    hb.hb_face_reference_blob.restype = ctypes.c_void_p
    hb.hb_blob_get_data.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint)]
    hb.hb_blob_get_data.restype = ctypes.c_void_p
    hb.hb_set_add.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
    hb.hb_set_add.restype = None
    hb.hb_blob_destroy.argtypes = [ctypes.c_void_p]
    hb.hb_face_destroy.argtypes = [ctypes.c_void_p]

    hbs.hb_subset_input_create_or_fail.argtypes = []
    hbs.hb_subset_input_create_or_fail.restype = ctypes.c_void_p
    hbs.hb_subset_input_unicode_set.argtypes = [ctypes.c_void_p]
    hbs.hb_subset_input_unicode_set.restype = ctypes.c_void_p
    hbs.hb_subset_or_fail.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    hbs.hb_subset_or_fail.restype = ctypes.c_void_p
    hbs.hb_subset_input_destroy.argtypes = [ctypes.c_void_p]

    blob = hb.hb_blob_create_from_file(os.fsencode(src_font))
    if not blob:
        raise RuntimeError(f"failed to open font file: {src_font}")
    face = hb.hb_face_create(blob, 0)
    inp = hbs.hb_subset_input_create_or_fail()
    if not inp:
        raise RuntimeError("hb_subset_input_create_or_fail returned NULL")

    uset = hbs.hb_subset_input_unicode_set(inp)
    for cp in sorted(codepoints):
        hb.hb_set_add(uset, cp)

    sub_face = hbs.hb_subset_or_fail(face, inp)
    if not sub_face:
        raise RuntimeError(f"hb_subset_or_fail failed for {src_font}")

    out_blob = hb.hb_face_reference_blob(sub_face)
    length = ctypes.c_uint(0)
    data_ptr = hb.hb_blob_get_data(out_blob, ctypes.byref(length))
    if not data_ptr or length.value == 0:
        raise RuntimeError("subset blob is empty")

    data = ctypes.string_at(data_ptr, length.value)
    dst_font.parent.mkdir(parents=True, exist_ok=True)
    dst_font.write_bytes(data)

    hb.hb_blob_destroy(out_blob)
    hb.hb_face_destroy(sub_face)
    hbs.hb_subset_input_destroy(inp)
    hb.hb_face_destroy(face)
    hb.hb_blob_destroy(blob)
    return len(data)


def main() -> int:
    repo = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description="Subset UI font for Scene")
    parser.add_argument(
        "--regular",
        type=Path,
        default=Path("/usr/share/fonts/TTF/MiSans-Regular.ttf"),
        help="Source Regular TTF font",
    )
    parser.add_argument(
        "--medium",
        type=Path,
        default=Path("/usr/share/fonts/TTF/MiSans-Medium.ttf"),
        help="Source Medium TTF font",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=repo / "assets" / "fonts",
        help="Output directory for subset TTF files",
    )
    args = parser.parse_args()

    cps = collect_codepoints(repo / "src")
    print(f"collected {len(cps)} unique UI codepoints")

    reg_bytes = subset_font(args.regular, args.out_dir / "MiSans-Regular-subset.ttf", cps)
    print(f"wrote MiSans-Regular-subset.ttf ({reg_bytes / 1024:.1f} KiB)")

    if args.medium.exists():
        med_bytes = subset_font(args.medium, args.out_dir / "MiSans-Medium-subset.ttf", cps)
        print(f"wrote MiSans-Medium-subset.ttf ({med_bytes / 1024:.1f} KiB)")

    return 0


if __name__ == "__main__":
    sys.exit(main())
