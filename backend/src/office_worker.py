# -*- coding: utf-8 -*-
"""Python Office worker for Kofu (Tauri + Rust shell).

Supports one-shot stdin JSON mode and persistent `--daemon` JSONL mode:
- `docx` / `word`: create .docx from legacy `content` or `OfficeSnapshot` `blocks`.
- `pptx` / `powerpoint`: create .pptx from legacy `slides` or `OfficeSnapshot` `slides`.
- `inspect`: parse an existing .docx/.pptx into unified `OfficeSnapshot` JSON,
  extracting embedded images into `.kofu_cache/preview_assets/`.
- `save_snapshot`: regenerate a .docx/.pptx from an `OfficeSnapshot` object.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import sys
from typing import Any, Dict, List, Optional


def _ensure_import_path() -> None:
    src_dir = Path(__file__).resolve().parent
    if str(src_dir) not in sys.path:
        sys.path.insert(0, str(src_dir))


_ensure_import_path()
from office_agent import OfficeAgent  # noqa: E402
from paths import CACHE_DIR  # noqa: E402

_CONTENT_TYPE_EXT = {
    "image/png": ".png",
    "image/jpeg": ".jpg",
    "image/jpg": ".jpg",
    "image/webp": ".webp",
    "image/gif": ".gif",
    "image/bmp": ".bmp",
    "image/tiff": ".tiff",
}

_PREVIEWABLE_EXTS = {".png", ".jpg", ".jpeg", ".webp"}
_FOOTER_RE = re.compile(r"^Kofu AI\s*\|\s*\d+\s*/\s*\d+$")


def _resolve_output_path(raw_path: str) -> Path:
    if "\x00" in raw_path:
        raise ValueError("Invalid path: null bytes are not allowed")
    out_path = Path(raw_path).expanduser()
    if not out_path.is_absolute():
        out_path = Path.cwd() / out_path
    out_path.parent.mkdir(parents=True, exist_ok=True)
    return out_path


def _resolve_existing_office_file(raw_path: Any) -> Path:
    if not raw_path or not isinstance(raw_path, str):
        raise ValueError("Missing required string field: 'path' (or 'file_path')")
    if "\x00" in raw_path:
        raise ValueError("Invalid path: null bytes are not allowed")
    candidate = Path(raw_path).expanduser()
    if not candidate.is_absolute():
        candidate = Path.cwd() / candidate
    if not candidate.exists():
        raise FileNotFoundError(f"Office file does not exist: {candidate}")
    resolved = candidate.resolve()
    if not resolved.is_file():
        raise ValueError(f"Office path is not a regular file: {candidate}")
    if resolved.suffix.lower() not in (".docx", ".pptx"):
        raise ValueError(f"Unsupported file extension '{resolved.suffix}'. Expected '.docx' or '.pptx'.")
    return resolved


def _extract_preview_asset(
    blob: bytes,
    content_type: str,
    ext_hint: str,
    stem: str,
    file_hash: str,
    asset_index: int,
) -> Optional[str]:
    if not blob:
        return None
    ext = _CONTENT_TYPE_EXT.get((content_type or "").lower().strip(), "")
    if not ext and ext_hint:
        ext = ext_hint.lower() if ext_hint.startswith(".") else f".{ext_hint.lower()}"
    if ext == ".jpeg":
        ext = ".jpg"

    data = blob
    if ext not in _PREVIEWABLE_EXTS:
        try:
            from PIL import Image

            with Image.open(io.BytesIO(blob)) as im:
                buf = io.BytesIO()
                converted = im.convert("RGBA") if im.mode in ("P", "LA") else im
                converted.save(buf, format="PNG")
                data = buf.getvalue()
                ext = ".png"
        except Exception:
            if not ext:
                ext = ".bin"

    preview_dir = Path(CACHE_DIR) / "preview_assets"
    preview_dir.mkdir(parents=True, exist_ok=True)

    safe_stem = re.sub(r"[^A-Za-z0-9_-]+", "_", stem).strip("_") or "asset"
    safe_stem = safe_stem[:32]
    filename = f"{safe_stem}_{file_hash}_{asset_index}{ext}"
    asset_path = preview_dir / filename
    asset_path.write_bytes(data)
    return str(asset_path.resolve())


def _inspect_docx(file_path: Path) -> Dict[str, Any]:
    from docx import Document
    from docx.enum.text import WD_ALIGN_PARAGRAPH
    from docx.table import Table
    from docx.text.paragraph import Paragraph

    document = Document(str(file_path))
    file_hash = hashlib.sha256(str(file_path).encode("utf-8")).hexdigest()[:10]
    blocks: List[Dict[str, Any]] = []
    doc_title: Optional[str] = None
    asset_idx = 0

    r_embed_attr = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}embed"
    r_id_attr = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id"

    for child in document.element.body:
        tag = child.tag
        if tag.endswith("}p"):
            p = Paragraph(child, document)

            # Extract embedded drawing/VML images in paragraph order
            blips = child.xpath('.//*[local-name()="blip"]')
            vml_imgs = child.xpath('.//*[local-name()="imagedata"]')
            rel_ids: List[str] = []
            for b in blips:
                rid = b.get(r_embed_attr)
                if rid:
                    rel_ids.append(rid)
            for v in vml_imgs:
                rid = v.get(r_id_attr)
                if rid:
                    rel_ids.append(rid)

            for rid in rel_ids:
                part = document.part.related_parts.get(rid)
                if part is not None and hasattr(part, "blob"):
                    part_ext = Path(str(getattr(part, "partname", ""))).suffix
                    asset_path = _extract_preview_asset(
                        part.blob,
                        getattr(part, "content_type", ""),
                        part_ext,
                        file_path.stem,
                        file_hash,
                        asset_idx,
                    )
                    asset_idx += 1
                    if asset_path:
                        blocks.append(
                            {
                                "kind": "image",
                                "image_path": asset_path,
                                "caption": None,
                            }
                        )

            raw_text = p.text.strip()
            if not raw_text:
                continue

            style_name = ((p.style.name if p.style else "") or "").strip()
            s_low = style_name.lower()

            # Attach caption to immediately preceding image block when styled as caption or centered italic
            non_empty_runs = [r for r in p.runs if r.text.strip()]
            is_centered_italic = (
                p.alignment == WD_ALIGN_PARAGRAPH.CENTER
                and bool(non_empty_runs)
                and all(bool(r.italic) for r in non_empty_runs)
                and len(raw_text) <= 250
            )
            if (
                blocks
                and blocks[-1]["kind"] == "image"
                and blocks[-1].get("caption") is None
                and (s_low in ("caption", "descripción", "epígrafe") or is_centered_italic)
            ):
                blocks[-1]["caption"] = raw_text
                continue

            if s_low in ("title", "título") or s_low == "heading 0":
                if doc_title is None:
                    doc_title = raw_text
                blocks.append({"kind": "heading", "level": 1, "text": raw_text})
            elif s_low.startswith("heading ") or s_low.startswith("título "):
                m = re.search(r"(\d+)", s_low)
                level = max(1, min(int(m.group(1)), 4)) if m else 1
                if doc_title is None and level == 1:
                    doc_title = raw_text
                blocks.append({"kind": "heading", "level": level, "text": raw_text})
            elif s_low.startswith("subtitle") or s_low.startswith("subtítulo"):
                blocks.append({"kind": "heading", "level": 2, "text": raw_text})
            elif (
                s_low.startswith("list bullet")
                or s_low.startswith("lista con viñetas")
                or raw_text.startswith("• ")
            ):
                item_text = re.sub(r"^[•\-*]\s+", "", raw_text) if raw_text.startswith("• ") else raw_text
                if blocks and blocks[-1]["kind"] == "bullets":
                    blocks[-1]["items"].append(item_text)
                else:
                    blocks.append({"kind": "bullets", "items": [item_text]})
            else:
                blocks.append({"kind": "paragraph", "text": raw_text})

        elif tag.endswith("}tbl"):
            tbl = Table(child, document)
            rows = [[cell.text.strip() for cell in row.cells] for row in tbl.rows]
            blocks.append({"kind": "table", "rows": rows})

    indexed_blocks: List[Dict[str, Any]] = []
    for idx, blk in enumerate(blocks):
        entry = {"id": f"block_{idx}", **blk}
        indexed_blocks.append(entry)

    return {
        "format": "docx",
        "title": doc_title or file_path.stem,
        "style": "professional",
        "template_path": str(file_path),
        "blocks": indexed_blocks,
    }


def _inspect_pptx(file_path: Path) -> Dict[str, Any]:
    from pptx import Presentation
    from pptx.enum.shapes import MSO_SHAPE_TYPE, PP_PLACEHOLDER

    prs = Presentation(str(file_path))
    file_hash = hashlib.sha256(str(file_path).encode("utf-8")).hexdigest()[:10]
    slide_layouts = list(prs.slide_layouts)
    ignored_ph_types = {
        PP_PLACEHOLDER.DATE,
        PP_PLACEHOLDER.FOOTER,
        PP_PLACEHOLDER.SLIDE_NUMBER,
    }
    slides_out: List[Dict[str, Any]] = []
    asset_idx = 0

    for idx, slide in enumerate(prs.slides):
        try:
            layout_idx = slide_layouts.index(slide.slide_layout)
        except ValueError:
            layout_idx = 0 if idx == 0 else 1

        title_shape = slide.shapes.title
        title_text = title_shape.text.strip() if (title_shape and title_shape.has_text_frame) else ""

        body_parts: List[str] = []
        image_path: Optional[str] = None
        image_position: Optional[str] = None

        for shape in slide.shapes:
            if title_shape is not None and shape == title_shape:
                continue

            is_placeholder = shape.shape_type == MSO_SHAPE_TYPE.PLACEHOLDER
            if is_placeholder:
                try:
                    if shape.placeholder_format.type in ignored_ph_types:
                        continue
                except Exception:
                    pass

            if shape.shape_type == MSO_SHAPE_TYPE.PICTURE or (
                is_placeholder and hasattr(shape, "image")
            ):
                if image_path is None:
                    try:
                        img = shape.image
                        extracted = _extract_preview_asset(
                            img.blob,
                            getattr(img, "content_type", ""),
                            getattr(img, "ext", ""),
                            file_path.stem,
                            file_hash,
                            asset_idx,
                        )
                        asset_idx += 1
                        if extracted:
                            image_path = extracted
                            if shape.left is not None and prs.slide_width:
                                rel_cx = (shape.left + (shape.width or 0) / 2) / prs.slide_width
                                if rel_cx >= 0.48:
                                    image_position = "right"
                                elif rel_cx <= 0.42:
                                    image_position = "left"
                                else:
                                    image_position = "center"
                            else:
                                image_position = "right"
                    except Exception:
                        pass
                continue

            if shape.has_text_frame:
                txt = shape.text.strip()
                if not txt or _FOOTER_RE.match(txt):
                    continue
                body_parts.append(txt)

        notes_text: Optional[str] = None
        try:
            if slide.has_notes_slide and slide.notes_slide.notes_text_frame:
                nt = slide.notes_slide.notes_text_frame.text.strip()
                if nt:
                    notes_text = nt
        except Exception:
            pass

        slides_out.append(
            {
                "id": f"slide_{idx}",
                "index": idx,
                "layout": layout_idx,
                "title": title_text,
                "body": "\n".join(body_parts),
                "notes": notes_text,
                "image_path": image_path,
                "image_position": image_position,
            }
        )

    deck_title = next((s["title"] for s in slides_out if s["title"]), None) or file_path.stem
    return {
        "format": "pptx",
        "title": deck_title,
        "theme": "professional",
        "template_path": str(file_path),
        "slides": slides_out,
    }


def inspect_office_file(raw_path: Any) -> Dict[str, Any]:
    file_path = _resolve_existing_office_file(raw_path)
    ext = file_path.suffix.lower()
    if ext == ".docx":
        return _inspect_docx(file_path)
    if ext == ".pptx":
        return _inspect_pptx(file_path)
    raise ValueError(f"Unsupported file extension '{ext}'. Expected '.docx' or '.pptx'.")


def _normalize_docx_blocks(snapshot: Dict[str, Any]) -> List[Dict[str, Any]]:
    blocks = snapshot.get("blocks")
    if blocks is None:
        blocks = snapshot.get("content") or snapshot.get("content_data") or snapshot.get("sections") or []
    if not isinstance(blocks, list):
        raise ValueError("'blocks' must be a list of document blocks")
    if not blocks and snapshot.get("title"):
        return [{"kind": "heading", "level": 1, "text": str(snapshot["title"])}]
    return blocks


def process_request(payload: Dict[str, Any], agent: Optional[OfficeAgent] = None) -> Dict[str, Any]:
    """Execute a Word/PowerPoint generation, inspect, or save_snapshot request."""
    _ensure_import_path()
    worker_agent = agent if agent is not None else OfficeAgent()
    nested = payload.get("payload") if isinstance(payload.get("payload"), dict) else {}

    def _pick(key: str, default: Any = None) -> Any:
        if key in nested and nested[key] is not None:
            return nested[key]
        return payload.get(key, default)

    explicit_action = str(payload.get("action") or nested.get("action") or "").strip().lower()
    fmt = str(payload.get("format") or nested.get("format") or payload.get("type") or "").strip().lower()

    if explicit_action == "inspect":
        raw_input = (
            payload.get("path")
            or payload.get("file_path")
            or payload.get("input_path")
            or payload.get("output_path")
            or nested.get("path")
            or nested.get("file_path")
            or nested.get("input_path")
            or nested.get("output_path")
        )
        file_path = _resolve_existing_office_file(raw_input)
        snapshot = inspect_office_file(str(file_path))
        return {
            "ok": True,
            "action": "inspect",
            "path": str(file_path),
            "error": None,
            "snapshot": snapshot,
        }

    if explicit_action == "save_snapshot":
        snapshot = (
            payload.get("snapshot")
            if isinstance(payload.get("snapshot"), dict)
            else (
                nested.get("snapshot")
                if isinstance(nested.get("snapshot"), dict)
                else (nested if ("blocks" in nested or "slides" in nested) else payload)
            )
        )
        raw_output = (
            payload.get("output_path")
            or nested.get("output_path")
            or snapshot.get("output_path")
            or payload.get("path")
        )
        if not raw_output or not isinstance(raw_output, str):
            raise ValueError("Missing required string field: 'output_path'")
        output_path = str(_resolve_output_path(raw_output))
        save_backup = bool(_pick("save_backup", False))
        snap_fmt = str(snapshot.get("format") or fmt or "").strip().lower()
        if not snap_fmt:
            if "blocks" in snapshot:
                snap_fmt = "docx"
            elif "slides" in snapshot:
                snap_fmt = "pptx"
            else:
                snap_fmt = Path(output_path).suffix.lstrip(".").lower()

        template_path: Any = snapshot.get("template_path") or _pick("template_path")
        if isinstance(template_path, str):
            template_path = template_path.strip() or None

        expected_ext = ".docx" if snap_fmt in ("word", "docx") else (
            ".pptx" if snap_fmt in ("powerpoint", "pptx") else ""
        )
        out_file = Path(output_path)
        if expected_ext and out_file.is_file() and out_file.suffix.lower() == expected_ext and out_file.stat().st_size > 0:
            use_existing_output = template_path is None
            if not use_existing_output and isinstance(template_path, (str, os.PathLike)):
                tpl_candidate = Path(template_path)
                if not tpl_candidate.exists() or tpl_candidate.resolve() == out_file.resolve():
                    use_existing_output = True
            if use_existing_output:
                template_path = io.BytesIO(out_file.read_bytes())

        if snap_fmt in ("word", "docx"):
            blocks = _normalize_docx_blocks(snapshot)
            style = str(snapshot.get("style") or _pick("style") or "professional")
            result = worker_agent.create_word_document(
                output_path=output_path,
                content_data=blocks,
                template_path=template_path,
                style=style,
                save_backup=save_backup,
            )
            return {
                "ok": True,
                "action": "save_snapshot",
                "path": result["file_path"],
                "error": None,
                **result,
            }

        if snap_fmt in ("powerpoint", "pptx"):
            slides = snapshot.get("slides")
            if slides is None:
                slides = snapshot.get("slides_data") or []
            if not isinstance(slides, list):
                raise ValueError("'slides' must be a list of slide objects")
            theme = str(snapshot.get("theme") or _pick("theme") or "professional")
            result = worker_agent.create_powerpoint(
                output_path=output_path,
                slides_data=slides,
                template_path=template_path,
                theme=theme,
                save_backup=save_backup,
            )
            return {
                "ok": True,
                "action": "save_snapshot",
                "path": result["file_path"],
                "error": None,
                **result,
            }

        raise ValueError(f"Unsupported snapshot format '{snap_fmt}'. Expected 'docx' or 'pptx'.")

    action = fmt or explicit_action
    raw_output = payload.get("output_path") or nested.get("output_path")
    if not raw_output or not isinstance(raw_output, str):
        raise ValueError("Missing required string field: 'output_path'")

    output_path = str(_resolve_output_path(raw_output))
    template_path = _pick("template_path")
    save_backup = bool(_pick("save_backup", False))

    if action in ("word", "docx"):
        blocks = _pick("blocks")
        if blocks is not None:
            content = _normalize_docx_blocks({"blocks": blocks, "title": _pick("title")})
        else:
            content = _pick("content") or _pick("content_data") or _pick("sections") or []
        if not isinstance(content, list):
            raise ValueError("'content' must be a list of document blocks")
        style = str(_pick("style") or "professional")
        result = worker_agent.create_word_document(
            output_path=output_path,
            content_data=content,
            template_path=template_path,
            style=style,
            save_backup=save_backup,
        )
        return {
            "ok": True,
            "action": "word",
            "path": result["file_path"],
            "error": None,
            **result,
        }

    if action in ("powerpoint", "pptx"):
        slides = _pick("slides")
        if slides is None:
            slides = _pick("slides_data") or []
        if not isinstance(slides, list):
            raise ValueError("'slides' must be a list of slide objects")
        theme = str(_pick("theme") or "professional")
        result = worker_agent.create_powerpoint(
            output_path=output_path,
            slides_data=slides,
            template_path=template_path,
            theme=theme,
            save_backup=save_backup,
        )
        return {
            "ok": True,
            "action": "powerpoint",
            "path": result["file_path"],
            "error": None,
            **result,
        }

    raise ValueError(
        f"Unsupported action/format '{action}'. Expected 'docx'/'word', 'pptx'/'powerpoint', 'inspect', or 'save_snapshot'."
    )


def _run_daemon() -> int:
    """Keep OfficeAgent, python-docx, and python-pptx warm and process JSONL stdin."""
    import docx  # noqa: F401
    import pptx  # noqa: F401

    agent = OfficeAgent()
    while True:
        raw_line = sys.stdin.readline()
        if not raw_line:
            break
        line = raw_line.strip()
        if not line:
            continue
        try:
            payload = json.loads(line)
            if not isinstance(payload, dict):
                raise ValueError("JSON request line must be an object")
            result = process_request(payload, agent=agent)
        except Exception as exc:
            result = {"ok": False, "error": str(exc)}
        sys.stdout.write(json.dumps(result, ensure_ascii=False) + "\n")
        sys.stdout.flush()
    return 0


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Kofu Python Office worker")
    parser.add_argument(
        "--daemon",
        action="store_true",
        help="Run in persistent JSONL stdin/stdout daemon mode with warm docx/pptx modules.",
    )
    args = parser.parse_args(argv)

    if args.daemon:
        return _run_daemon()

    try:
        raw = sys.stdin.read()
        if not raw.strip():
            raise ValueError("Empty stdin; expected JSON payload")
        payload = json.loads(raw)
        if not isinstance(payload, dict):
            raise ValueError("JSON root must be an object")
        result = process_request(payload)
        sys.stdout.write(json.dumps(result, ensure_ascii=False) + "\n")
        sys.stdout.flush()
        return 0
    except Exception as exc:
        err = {"ok": False, "error": str(exc)}
        sys.stdout.write(json.dumps(err, ensure_ascii=False) + "\n")
        sys.stdout.flush()
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
