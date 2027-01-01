#!/usr/bin/env python3
"""
Zero-dependency CLI tool for Table-Driven Architecture (Dual-Track: @table:* Code Truth + .tables/ Local Overlay).

Commands:
  init      Scaffold .tables/ directory with standard templates
  discover  Reverse-probe non-compliant general codebases (enums, routes, events) into a .tables/ draft
  extract   Extract declarative tables directly from compliant source code (@table:* and TransitionRule)
  status    Check dual-track freshness & confidence (content-diff for extracted, git-diff/mtime for overlay)
  context   One-shot engineering structure slice (--touch <object_or_file>) for Feature & Debug work
  query     Extract goal-driven linked slices (--object, --from/--to, --kind, --op, --live)
  dag       Generate Mermaid flowchart TD diagrams directly from tables or live code
  audit     Two-way audit: table completeness/cross-table integrity + optional --check-code bypass scan
  stamp     Refresh updated_at and verified_commit frontmatter in .tables/*.md files
"""

from __future__ import annotations

import argparse
import collections
import datetime
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Set, Tuple

# ---------------------------------------------------------------------------
# Declarative Schema Tables (Single Source of Truth for the Tool Itself)
# ---------------------------------------------------------------------------

SECTION_SCHEMAS: Dict[str, Tuple[str, List[str]]] = {
    "objects": ("Objects", ["Object", "IdField", "AuthorityStore", "DerivedViews", "Owner", "Stateful"]),
    "relations": ("Relations", ["From", "Relation", "To", "Cardinality", "Direction", "Cascade"]),
    "transitions": ("Transitions", ["Object", "From", "Op", "Guard", "To", "Emit", "Source"]),
    "decisions": ("Decisions", ["Object", "State", "Fact", "Op", "Escalation", "Source"]),
    "protocols": ("Protocols", ["Direction", "Protocol", "WireKey", "Canonical", "TargetOp", "Source"]),
    "events": ("Events", ["Event", "Mode", "Producer", "Consumer", "TargetOp", "Coalesce", "OnFailure", "Source"]),
    "permissions": ("Permissions", ["Actor", "Channel", "Target", "Effect", "Guard", "Source"]),
    "resources": ("Resources", ["Resource", "Owner", "ConcurrencyRule", "AcquireAt", "ReleaseAt", "Recovery", "Source"]),
    "config": ("Config", ["Key", "Type", "SourcePriority", "Default", "HotReload", "Sensitive", "Source"]),
    "chips": ("Chips", ["ChipId", "Tier", "ColdPolicy", "InPort", "OutPort", "Effect", "Owner", "SealedRef", "Source"]),
}

SEMANTIC_COMPARE_COLS: Dict[str, Tuple[str, ...]] = {
    "objects": ("Object", "IdField", "AuthorityStore", "Owner", "Stateful"),
    "relations": ("From", "Relation", "To", "Cardinality", "Direction", "Cascade"),
    "transitions": ("Object", "From", "Op", "Guard", "To", "Emit"),
    "decisions": ("Object", "State", "Fact", "Op", "Escalation"),
    "protocols": ("Direction", "Protocol", "WireKey", "Canonical", "TargetOp"),
    "events": ("Event", "Mode", "Producer", "Consumer", "TargetOp", "Coalesce", "OnFailure"),
    "permissions": ("Actor", "Channel", "Target", "Effect", "Guard"),
    "resources": ("Resource", "Owner", "ConcurrencyRule", "AcquireAt", "ReleaseAt"),
    "config": ("Key", "Type", "SourcePriority", "Default", "HotReload", "Sensitive"),
    "chips": ("ChipId", "Tier", "ColdPolicy", "InPort", "OutPort", "Effect", "Owner", "SealedRef"),
}

HEADING_TO_KIND: Dict[str, str] = {title.lower(): kind for kind, (title, _) in SECTION_SCHEMAS.items()}

TAG_KIND_ALIASES: Dict[str, str] = {
    "object": "objects",
    "objects": "objects",
    "relation": "relations",
    "relations": "relations",
    "transition": "transitions",
    "transitions": "transitions",
    "fsm": "transitions",
    "decision": "decisions",
    "decisions": "decisions",
    "policy": "decisions",
    "protocol": "protocols",
    "protocols": "protocols",
    "route": "protocols",
    "routes": "protocols",
    "ui": "protocols",
    "event": "events",
    "events": "events",
    "permission": "permissions",
    "permissions": "permissions",
    "resource": "resources",
    "resources": "resources",
    "config": "config",
    "chip": "chips",
    "chips": "chips",
}

CODE_EXTS: Set[str] = {
    ".rs",
    ".ts",
    ".tsx",
    ".js",
    ".mjs",
    ".cjs",
    ".py",
    ".go",
    ".java",
    ".kt",
    ".swift",
    ".cs",
    ".c",
    ".cc",
    ".cpp",
    ".h",
    ".hpp",
    ".rb",
}

SKIP_DIRS: Set[str] = {
    ".git",
    ".tables",
    ".ha-scratch",
    ".worktrees",
    "worktrees",
    "target",
    "node_modules",
    "dist",
    "build",
    "vendor",
    "__pycache__",
    ".venv",
    ".next",
    ".gradle",
    "out",
    "coverage",
    "mini-daemon",
}

TERMINAL_WORD_TOKENS: Set[str] = {
    "closed",
    "succeeded",
    "success",
    "failed",
    "stopped",
    "resolved",
    "dismissed",
    "removed",
    "archived",
    "completed",
    "cancelled",
    "canceled",
    "rejected",
    "approved",
    "done",
    "exhausted",
    "terminal",
    "dead",
    "aborted",
    "finished",
}

INITIAL_WORD_TOKENS: Set[str] = {
    "created",
    "open",
    "draft",
    "pending",
    "init",
    "initial",
    "idle",
    "new",
    "queued",
    "fresh",
    "healthy",
    "unknown",
    "agentidle",
    "ok",
    "ready",
    "unstarted",
}

CONFIDENCE_TABLE: Dict[str, str] = {
    "FRESH": "HIGH",
    "EXTRACTED": "HIGH",
    "STALE": "LOW",
    "UNSTAMPED": "LOW",
    "BROKEN_PATHS": "ZERO",
    "MISSING": "ZERO",
}


# ---------------------------------------------------------------------------
# Git & Time Helpers
# ---------------------------------------------------------------------------


def utc_now_iso() -> str:
    return datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


def parse_iso_ts(raw: str) -> Optional[datetime.datetime]:
    s = raw.strip().strip('"').strip("'")
    if not s:
        return None
    if s.endswith("Z"):
        s = s[:-1] + "+00:00"
    try:
        dt = datetime.datetime.fromisoformat(s)
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=datetime.timezone.utc)
        return dt.astimezone(datetime.timezone.utc)
    except ValueError:
        return None


def run_git(root: Path, args: Sequence[str]) -> Optional[str]:
    try:
        proc = subprocess.run(
            ["git", *args],
            cwd=str(root),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=10,
        )
        if proc.returncode == 0:
            return proc.stdout.strip()
    except (OSError, subprocess.SubprocessError):
        pass
    return None


def is_git_repo(root: Path) -> bool:
    return run_git(root, ["rev-parse", "--is-inside-work-tree"]) == "true"


def git_head_short(root: Path) -> str:
    return run_git(root, ["rev-parse", "--short", "HEAD"]) or ""


def git_commit_exists(root: Path, rev: str) -> bool:
    if not rev or rev == "none":
        return False
    return run_git(root, ["cat-file", "-t", f"{rev}^{{commit}}"]) == "commit"


def max_mtime_iso(root: Path, rel_paths: Sequence[str]) -> Optional[str]:
    latest = 0.0
    for rel in rel_paths:
        p = root / rel
        if p.is_file():
            latest = max(latest, p.stat().st_mtime)
        elif p.is_dir():
            for dp, dns, fns in os.walk(p):
                dns[:] = [d for d in dns if d not in SKIP_DIRS]
                for fn in fns:
                    fp = Path(dp) / fn
                    try:
                        latest = max(latest, fp.stat().st_mtime)
                    except OSError:
                        pass
    if latest <= 0:
        return None
    return (
        datetime.datetime.fromtimestamp(latest, tz=datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z")
    )


# ---------------------------------------------------------------------------
# Frontmatter & Markdown Table Parser / Renderer
# ---------------------------------------------------------------------------


def parse_frontmatter(text: str) -> Tuple[Dict[str, Any], str]:
    lines = text.splitlines()
    if not lines or lines[0].strip() != "---":
        return {}, text
    end_idx = None
    for i in range(1, len(lines)):
        if lines[i].strip() == "---":
            end_idx = i
            break
    if end_idx is None:
        return {}, text
    meta: Dict[str, Any] = {}
    current_list_key: Optional[str] = None
    for raw in lines[1:end_idx]:
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if stripped.startswith("- ") and current_list_key is not None:
            meta.setdefault(current_list_key, []).append(stripped[2:].strip().strip('"').strip("'"))
            continue
        if ":" in stripped:
            k, v = stripped.split(":", 1)
            k = k.strip()
            v = v.strip()
            if v == "":
                meta[k] = []
                current_list_key = k
            else:
                meta[k] = v.strip('"').strip("'")
                current_list_key = None
    body = "\n".join(lines[end_idx + 1 :])
    return meta, body


def render_frontmatter(meta: Dict[str, Any]) -> str:
    out = ["---"]
    ordered = ["module", "mode", "updated_at", "verified_commit", "source_paths"]
    keys = [k for k in ordered if k in meta] + [k for k in meta if k not in ordered]
    for k in keys:
        v = meta[k]
        if isinstance(v, list):
            out.append(f"{k}:")
            for item in v:
                out.append(f"  - {item}")
        else:
            out.append(f"{k}: {v}")
    out.append("---")
    return "\n".join(out)


def split_md_row(line: str) -> List[str]:
    s = line.strip()
    if s.startswith("|"):
        s = s[1:]
    if s.endswith("|"):
        s = s[:-1]
    return [cell.strip() for cell in s.split("|")]


def normalize_row_defaults(kind: str, row: Dict[str, str]) -> Dict[str, str]:
    if kind == "transitions":
        if not row.get("Guard"):
            row["Guard"] = "-"
        if not row.get("Emit"):
            row["Emit"] = "-"
    return row


def parse_markdown_tables(text: str, rel_file: str, module_name: str) -> Dict[str, List[Dict[str, str]]]:
    _, body = parse_frontmatter(text)
    result: Dict[str, List[Dict[str, str]]] = {k: [] for k in SECTION_SCHEMAS}
    current_kind: Optional[str] = None
    in_code_fence = False
    lines = body.splitlines()
    i = 0
    while i < len(lines):
        line = lines[i]
        stripped = line.strip()
        if stripped.startswith("```"):
            in_code_fence = not in_code_fence
            i += 1
            continue
        if in_code_fence:
            i += 1
            continue
        if stripped.startswith("## "):
            heading = stripped[3:].strip().lower()
            current_kind = HEADING_TO_KIND.get(heading)
            i += 1
            continue
        if current_kind and stripped.startswith("|") and i + 1 < len(lines):
            sep = lines[i + 1].strip()
            if sep.startswith("|") and set(sep.replace("|", "").replace("-", "").replace(":", "").strip()) == set():
                headers = split_md_row(line)
                i += 2
                while i < len(lines) and lines[i].strip().startswith("|"):
                    cells = split_md_row(lines[i])
                    if any(c for c in cells):
                        row: Dict[str, str] = {}
                        for idx, h in enumerate(headers):
                            row[h] = cells[idx] if idx < len(cells) else ""
                        normalize_row_defaults(current_kind, row)
                        row["_file"] = rel_file
                        row["_module"] = module_name
                        result[current_kind].append(row)
                    i += 1
                continue
        i += 1
    return result


def render_md_table(kind: str, rows: Sequence[Dict[str, str]]) -> str:
    _, cols = SECTION_SCHEMAS[kind]
    lines = [
        "| " + " | ".join(cols) + " |",
        "| " + " | ".join("---" for _ in cols) + " |",
    ]
    for row in rows:
        norm = dict(row)
        normalize_row_defaults(kind, norm)
        vals = [str(norm.get(c, "")).replace("|", "\\|").strip() for c in cols]
        lines.append("| " + " | ".join(vals) + " |")
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Code-Side Polyglot Extractor (@table:* + Rust TransitionRule / *_ROUTES)
# ---------------------------------------------------------------------------


def clean_symbol(token: str) -> str:
    s = token.strip()
    # Strip trailing type casts like `as const`
    s = re.sub(r"\s+as\s+const$", "", s).strip()
    s = s.strip('"').strip("'").strip("`")
    if "::" in s:
        s = s.split("::")[-1]
    elif "." in s and not s.startswith("/") and not re.match(r"^[a-z0-9_]+\.[a-z0-9_.-]+$", s):
        parts = s.split(".")
        if parts[0] and parts[0][0].isupper():
            s = parts[-1]
    return s


def infer_object_name(const_name: str, type_hint: str, file_stem: str) -> str:
    if type_hint:
        base = type_hint.split("::")[-1].split(".")[-1]
        for suffix in (
            "LifecycleState",
            "WatchdogState",
            "ApprovalStatus",
            "ControlMode",
            "SessionState",
            "LeaseState",
            "RunState",
            "State",
            "Status",
        ):
            if base.endswith(suffix) and len(base) > len(suffix):
                return base[: -len(suffix)]
        return base
    clean = re.sub(r"_(TRANSITIONS|RULES|DISPATCH_TABLE|TABLE|ROUTES)$", "", const_name, flags=re.I)
    clean = re.sub(r"(Transitions|Rules|DispatchTable|Routes)$", "", clean)
    if clean:
        if "_" in clean or clean.isupper():
            return "".join(part.capitalize() for part in clean.lower().split("_") if part)
        return clean[0].upper() + clean[1:]
    return "".join(part.capitalize() for part in re.sub(r"_fsm_op$|_op$|_fsm$", "", file_stem).split("_") if part)


def parse_tag_attrs(attr_str: str) -> Dict[str, str]:
    attrs: Dict[str, str] = {}
    for m in re.finditer(r'([A-Za-z0-9_-]+)=("[^"]*"|\'[^\']*\'|[^\s]+)', attr_str):
        attrs[m.group(1).lower()] = m.group(2).strip('"').strip("'")
    return attrs


def extract_balanced_block(text: str, open_pos: int, open_ch: str, close_ch: str) -> Tuple[str, int, bool]:
    depth = 0
    in_str: Optional[str] = None
    escaped = False
    i = open_pos
    n = len(text)
    while i < n:
        ch = text[i]
        if in_str:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == in_str:
                in_str = None
        else:
            if ch in ('"', "'", "`"):
                in_str = ch
            elif ch == open_ch:
                depth += 1
            elif ch == close_ch:
                depth -= 1
                if depth == 0:
                    return text[open_pos + 1 : i], i, True
        i += 1
    return text[open_pos + 1 :], n - 1, False


def strip_line_comments(block: str) -> str:
    out_lines = []
    for line in block.splitlines():
        in_str: Optional[str] = None
        escaped = False
        cut = len(line)
        for idx, ch in enumerate(line):
            if in_str:
                if escaped:
                    escaped = False
                elif ch == "\\":
                    escaped = True
                elif ch == in_str:
                    in_str = None
            else:
                if ch in ('"', "'", "`"):
                    in_str = ch
                elif ch == "/" and idx + 1 < len(line) and line[idx + 1] == "/":
                    cut = idx
                    break
                elif ch == "#":
                    cut = idx
                    break
        out_lines.append(line[:cut])
    return "\n".join(out_lines)


def split_top_level(text: str, sep: str = ",") -> List[str]:
    parts: List[str] = []
    buf: List[str] = []
    depth = 0
    in_str: Optional[str] = None
    escaped = False
    for ch in text:
        if in_str:
            buf.append(ch)
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == in_str:
                in_str = None
        else:
            if ch in ('"', "'", "`"):
                in_str = ch
                buf.append(ch)
            elif ch in "([{":
                depth += 1
                buf.append(ch)
            elif ch in ")]}":
                depth = max(0, depth - 1)
                buf.append(ch)
            elif ch == sep and depth == 0:
                piece = "".join(buf).strip()
                if piece:
                    parts.append(piece)
                buf = []
            else:
                buf.append(ch)
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def locate_declaration_container(after: str) -> Optional[Tuple[int, str, str, str]]:
    """
    Find the outer collection container ([...], {...}, or (...)) for an @table:* declaration.
    Supports Rust `&[...]`, `vec![...]`, TS `Object.freeze([...])`, `defineTable([...])`,
    Go `= []TransitionRule{...}`, Java `= List.of(...)`, Python `= [...]` / `= ((...),)`.
    Returns (open_offset_in_after, open_ch, close_ch, header_prefix).
    """
    eq_m = re.search(r":?=|<-", after)
    if not eq_m:
        return None
    header = after[: eq_m.start()]
    rhs_start = eq_m.end()
    limit = min(len(after), rhs_start + 800)
    i = rhs_start
    in_str: Optional[str] = None
    escaped = False
    while i < limit:
        ch = after[i]
        if in_str:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == in_str:
                in_str = None
            i += 1
            continue
        if ch in ('"', "'", "`"):
            in_str = ch
            i += 1
            continue
        if ch == ";":
            return None
        if ch == "[":
            # Distinguish Go slice type prefix `[]Rule{...}` vs actual list literal `[...]`
            j = i + 1
            while j < limit and after[j].isspace():
                j += 1
            if j < limit and after[j] == "]":
                # Go slice type `[]Type{...}` -> skip `[]` and keep scanning to `{`
                i = j + 1
                continue
            return (i, "[", "]", header)
        if ch == "{":
            return (i, "{", "}", header)
        if ch == "(":
            # Check if wrapper function like `Object.freeze([...])` or `defineTable([...])` vs tuple `((...),)`
            inner, end_p, ok = extract_balanced_block(after, i, "(", ")")
            if ok:
                stripped_inner = inner.lstrip()
                if stripped_inner and stripped_inner[0] in "[{":
                    inner_off = inner.find(stripped_inner[0])
                    och = stripped_inner[0]
                    cch = "]" if och == "[" else "}"
                    return (i + 1 + inner_off, och, cch, header)
                return (i, "(", ")", header)
        i += 1
    return None


CTOR_CALL_RE = re.compile(r"([A-Za-z_][A-Za-z0-9_:]*(?:::new|\bRule|\bEntry|\bRow))\s*\(")
STRUCT_LIT_PREFIX_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_:]*\s*\{")


def parse_row_items(block: str) -> List[Tuple[int, List[str], Dict[str, str]]]:
    """Parse constructor calls `Rule::new(...)`, struct/object literals `{ k: v }`, tuples `(...)`, or arrays `[...]`."""
    cleaned = strip_line_comments(block)
    rows: List[Tuple[int, List[str], Dict[str, str]]] = []
    n = len(cleaned)
    i = 0
    while i < n:
        # 1) Named constructor call like `TransitionRule::new(...)`, `EventRule(...)`
        cm = CTOR_CALL_RE.match(cleaned, i)
        if cm:
            open_p = cm.end() - 1
            line_off = cleaned[:i].count("\n")
            inner, end, ok = extract_balanced_block(cleaned, open_p, "(", ")")
            if ok:
                args = [clean_symbol(a) for a in split_top_level(inner)]
                if len(args) >= 2:
                    rows.append((line_off, args, {}))
                i = end + 1
                continue
        # 2) Typed struct literal like `TransitionRule { from: A, op: B, to: C }` (Rust / Go)
        sm = STRUCT_LIT_PREFIX_RE.match(cleaned[i:])
        if sm:
            open_b = i + sm.end() - 1
            line_off = cleaned[:i].count("\n")
            inner, end, ok = extract_balanced_block(cleaned, open_b, "{", "}")
            if ok:
                kv, pos_args = parse_brace_fields(inner)
                if kv or len(pos_args) >= 2:
                    rows.append((line_off, pos_args, kv))
                i = end + 1
                continue
        ch = cleaned[i]
        if ch in "([{":
            close_ch = {"(": ")", "[": "]", "{": "}"}[ch]
            line_off = cleaned[:i].count("\n")
            inner, end, ok = extract_balanced_block(cleaned, i, ch, close_ch)
            if not ok:
                break
            if ch == "{":
                kv, pos_args = parse_brace_fields(inner)
                if kv or len(pos_args) >= 2:
                    rows.append((line_off, pos_args, kv))
            else:
                args = [clean_symbol(a) for a in split_top_level(inner)]
                if len(args) >= 2:
                    rows.append((line_off, args, {}))
            i = end + 1
            continue
        i += 1
    return rows


def parse_brace_fields(inner: str) -> Tuple[Dict[str, str], List[str]]:
    kv: Dict[str, str] = {}
    pos_args: List[str] = []
    for pair in split_top_level(inner):
        # Match `key: value` without splitting `Enum::Variant`
        m = re.match(r"^\s*['\"]?([A-Za-z0-9_]+)['\"]?\s*:(?!:)\s*(.+)$", pair, flags=re.S)
        if m:
            kv[m.group(1).lower()] = clean_symbol(m.group(2))
        else:
            val = clean_symbol(pair)
            if val:
                pos_args.append(val)
    return kv, pos_args


def map_extracted_entry(
    kind: str,
    attrs: Dict[str, str],
    args: List[str],
    kv: Dict[str, str],
    source_ref: str,
    default_obj: str,
    module_name: str,
) -> Optional[Dict[str, str]]:
    obj = attrs.get("object", default_obj)
    if kind == "transitions":
        guard = "-"
        emit = "-"
        if kv and "from" in kv and "to" in kv and ("op" in kv or "on" in kv):
            frm, op, to = kv["from"], kv.get("op", kv.get("on", "")), kv["to"]
            guard = kv.get("guard", kv.get("cond", "-")) or "-"
            emit = kv.get(
                "emit", kv.get("event", kv.get("effect", kv.get("action", "-")))
            ) or "-"
        elif len(args) == 3:
            frm, op, to = args[0], args[1], args[2]
        elif len(args) == 4:
            frm, op, guard, to = args[0], args[1], args[2], args[3]
        elif len(args) >= 5:
            frm, op, guard, to, emit = args[0], args[1], args[2], args[3], args[4]
        else:
            return None
        row = {
            "Object": obj,
            "From": frm,
            "Op": op,
            "Guard": guard or "-",
            "To": to,
            "Emit": emit or "-",
            "Source": source_ref,
            "_module": module_name,
        }
        if "initial" in attrs:
            row["_initial"] = attrs["initial"]
        if "terminal" in attrs:
            row["_terminal"] = attrs["terminal"]
        return row
    if kind == "relations":
        if kv:
            frm = kv.get("from", "")
            rel = kv.get("relation", kv.get("rel", ""))
            to = kv.get("to", "")
            card = kv.get("cardinality", kv.get("card", ""))
            direction = kv.get("direction", kv.get("dir", "downward"))
            cascade = kv.get("cascade", "")
        elif len(args) >= 3:
            frm, rel, to = args[0], args[1], args[2]
            card = args[3] if len(args) > 3 else ""
            direction = args[4] if len(args) > 4 else "downward"
            cascade = args[5] if len(args) > 5 else ""
        else:
            return None
        if not (frm and rel and to):
            return None
        return {
            "From": frm,
            "Relation": rel,
            "To": to,
            "Cardinality": card,
            "Direction": direction,
            "Cascade": cascade,
            "_module": module_name,
        }
    if kind == "decisions":
        if kv:
            st = kv.get("state", "")
            fact = kv.get("fact", "*")
            op = kv.get("op", kv.get("action", kv.get("targetop", "")))
            esc = kv.get("escalation", "")
        elif len(args) == 2:
            st, fact, op, esc = args[0], "*", args[1], ""
        elif len(args) >= 3:
            st, fact, op = args[0], args[1], args[2]
            esc = args[3] if len(args) > 3 else ""
        else:
            return None
        return {"Object": obj, "State": st, "Fact": fact, "Op": op, "Escalation": esc, "Source": source_ref, "_module": module_name}
    if kind == "protocols":
        direction = attrs.get("dir", attrs.get("direction", "route"))
        proto = attrs.get("protocol", attrs.get("kind", "internal"))
        if kv:
            wire = kv.get("wire", kv.get("wirekey", kv.get("key", kv.get("path", ""))))
            canon = kv.get("canonical", kv.get("target", ""))
            op = kv.get("op", kv.get("targetop", ""))
        elif len(args) >= 2:
            wire, canon = args[0], args[1]
            op = args[2] if len(args) > 2 else ""
        else:
            return None
        return {
            "Direction": direction,
            "Protocol": proto,
            "WireKey": wire,
            "Canonical": canon,
            "TargetOp": op,
            "Source": source_ref,
            "_module": module_name,
        }
    if kind == "events":
        if kv:
            ev = kv.get("event", "")
            mode = kv.get("mode", "async_queue")
            prod = kv.get("producer", "")
            cons = kv.get("consumer", "")
            op = kv.get("op", kv.get("targetop", ""))
            coal = kv.get("coalesce", "none")
            fail = kv.get("onfailure", "")
        elif len(args) >= 4:
            ev, mode, prod, cons = args[0], args[1], args[2], args[3]
            op = args[4] if len(args) > 4 else ""
            coal = args[5] if len(args) > 5 else "none"
            fail = args[6] if len(args) > 6 else ""
        else:
            return None
        return {
            "Event": ev,
            "Mode": mode,
            "Producer": prod,
            "Consumer": cons,
            "TargetOp": op,
            "Coalesce": coal,
            "OnFailure": fail,
            "Source": source_ref,
            "_module": module_name,
        }
    if kind == "permissions":
        if kv:
            actor = kv.get("actor", kv.get("role", ""))
            ch = kv.get("channel", "*")
            target = kv.get("target", kv.get("capability", ""))
            eff = kv.get("effect", "deny")
            guard = kv.get("guard", "")
        elif len(args) >= 4:
            actor, ch, target, eff = args[0], args[1], args[2], args[3]
            guard = args[4] if len(args) > 4 else ""
        else:
            return None
        return {"Actor": actor, "Channel": ch, "Target": target, "Effect": eff, "Guard": guard, "Source": source_ref, "_module": module_name}
    if kind == "resources":
        if kv:
            res = kv.get("resource", "")
            owner = kv.get("owner", obj)
            rule = kv.get("concurrencyrule", kv.get("rule", ""))
            acq = kv.get("acquireat", "")
            rel = kv.get("releaseat", "")
            rec = kv.get("recovery", "")
        elif len(args) >= 5:
            res, owner, rule, acq, rel = args[0], args[1], args[2], args[3], args[4]
            rec = args[5] if len(args) > 5 else ""
        else:
            return None
        return {
            "Resource": res,
            "Owner": owner,
            "ConcurrencyRule": rule,
            "AcquireAt": acq,
            "ReleaseAt": rel,
            "Recovery": rec,
            "Source": source_ref,
            "_module": module_name,
        }
    if kind == "config":
        if kv:
            key = kv.get("key", "")
            typ = kv.get("type", "")
            prio = kv.get("sourcepriority", "")
            dft = kv.get("default", "")
            hot = kv.get("hotreload", "no")
            sens = kv.get("sensitive", "no")
        elif len(args) >= 4:
            key, typ, prio, dft = args[0], args[1], args[2], args[3]
            hot = args[4] if len(args) > 4 else "no"
            sens = args[5] if len(args) > 5 else "no"
        else:
            return None
        return {
            "Key": key,
            "Type": typ,
            "SourcePriority": prio,
            "Default": dft,
            "HotReload": hot,
            "Sensitive": sens,
            "Source": source_ref,
            "_module": module_name,
        }
    if kind == "objects":
        if kv:
            o = kv.get("object", obj)
            idf = kv.get("idfield", "")
            store = kv.get("authoritystore", "")
            views = kv.get("derivedviews", "")
            owner = kv.get("owner", "")
            stf = kv.get("stateful", "yes")
        elif len(args) >= 5:
            o, idf, store, views, owner = args[0], args[1], args[2], args[3], args[4]
            stf = args[5] if len(args) > 5 else "yes"
        else:
            return None
        return {
            "Object": o,
            "IdField": idf,
            "AuthorityStore": store,
            "DerivedViews": views,
            "Owner": owner,
            "Stateful": stf,
            "_module": module_name,
        }
    if kind == "chips":
        if kv:
            nkv = {k.replace("_", "").lower(): v for k, v in kv.items()}
            chip_id = nkv.get("chipid", nkv.get("id", ""))
            tier = nkv.get("tier", "")
            cold = nkv.get("coldpolicy", nkv.get("cold", ""))
            in_port = nkv.get("inport", nkv.get("in", ""))
            out_port = nkv.get("outport", nkv.get("out", ""))
            effect = nkv.get("effect", "")
            owner = nkv.get("owner", attrs.get("owner", module_name))
            sealed = nkv.get("sealedref", nkv.get("sealed", ""))
        elif len(args) >= 6:
            chip_id, tier, cold, in_port, out_port, effect = args[:6]
            owner = args[6] if len(args) > 6 else module_name
            sealed = args[7] if len(args) > 7 else ""
        else:
            return None
        if not (chip_id and tier):
            return None
        return {
            "ChipId": chip_id,
            "Tier": tier,
            "ColdPolicy": cold,
            "InPort": in_port,
            "OutPort": out_port,
            "Effect": effect,
            "Owner": owner,
            "SealedRef": sealed,
            "Source": source_ref,
            "_module": module_name,
        }
    return None


def extract_from_file_detailed(
    root: Path, file_path: Path
) -> Tuple[Dict[str, List[Dict[str, str]]], List[Dict[str, str]]]:
    rel = file_path.relative_to(root).as_posix()
    try:
        text = file_path.read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return {}, []
    found: Dict[str, List[Dict[str, str]]] = {k: [] for k in SECTION_SCHEMAS}
    parse_errors: List[Dict[str, str]] = []
    consumed_spans: List[Tuple[int, int]] = []

    def is_consumed(pos: int) -> bool:
        return any(s <= pos <= e for s, e in consumed_spans)

    # 1) Explicit @table:<kind> annotated static tables across all supported languages
    tag_re = re.compile(r"(?m)^[ \t]*(?://|#)[ \t]*@table:([A-Za-z0-9_-]+)([^\n]*)$")
    for m in tag_re.finditer(text):
        tag_line = text[: m.start()].count("\n") + 1
        raw_kind = m.group(1).lower()
        kind = TAG_KIND_ALIASES.get(raw_kind)
        if not kind:
            parse_errors.append(
                {
                    "code": "TABLE_PARSE_ERROR",
                    "target": f"{rel}:{tag_line}",
                    "detail": f"unknown @table kind '{raw_kind}'",
                }
            )
            continue
        attrs = parse_tag_attrs(m.group(2))
        if raw_kind == "routes":
            attrs.setdefault("dir", "route")
        elif raw_kind == "ui":
            attrs.setdefault("dir", "ui")

        after = text[m.end() : m.end() + 1200]
        loc = locate_declaration_container(after)
        if not loc:
            parse_errors.append(
                {
                    "code": "TABLE_PARSE_ERROR",
                    "target": f"{rel}:{tag_line}",
                    "detail": f"@table:{raw_kind} found no declaration container ([...], {{...}}, or (...)) after '='",
                }
            )
            continue
        rel_open, open_ch, close_ch, header_prefix = loc
        open_pos = m.end() + rel_open
        block, end_pos, balanced = extract_balanced_block(text, open_pos, open_ch, close_ch)
        if not balanced:
            parse_errors.append(
                {
                    "code": "TABLE_PARSE_ERROR",
                    "target": f"{rel}:{tag_line}",
                    "detail": f"@table:{raw_kind} container '{open_ch}...{close_ch}' is unbalanced",
                }
            )
            continue
        consumed_spans.append((open_pos, end_pos))
        base_line = text[:open_pos].count("\n") + 1
        name_m = re.search(r"(?:const|let|var|val|static)?\s*([A-Za-z_][A-Za-z0-9_]*)\s*(?::|$)", header_prefix.strip())
        const_name = name_m.group(1) if name_m else file_path.stem
        default_obj = infer_object_name(const_name, attrs.get("state", ""), file_path.stem)
        module_name = attrs.get("module", file_path.stem)

        extracted_count = 0
        if open_ch == "{" and raw_kind == "ui":
            cleaned = strip_line_comments(block)
            for km in re.finditer(r"(?m)^[ \t]*['\"]?([A-Za-z0-9_.-]+)['\"]?\s*:", cleaned):
                ln = base_line + cleaned[: km.start()].count("\n")
                found["protocols"].append(
                    {
                        "Direction": "ui",
                        "Protocol": attrs.get("kind", "ui_meta"),
                        "WireKey": km.group(1),
                        "Canonical": attrs.get("object", default_obj),
                        "TargetOp": "",
                        "Source": f"{rel}:{ln}",
                        "_module": module_name,
                    }
                )
                extracted_count += 1
        else:
            for line_off, args, kv in parse_row_items(block):
                row = map_extracted_entry(
                    kind, attrs, args, kv, f"{rel}:{base_line + line_off}", default_obj, module_name
                )
                if row:
                    found[kind].append(row)
                    extracted_count += 1

        if extracted_count == 0:
            parse_errors.append(
                {
                    "code": "TABLE_PARSE_ERROR",
                    "target": f"{rel}:{tag_line}",
                    "detail": f"@table:{raw_kind} declaration yielded 0 valid rows matching schema '{kind}'",
                }
            )

    # 2) Auto-detect untagged Rust `const *_TRANSITIONS: &[TransitionRule<S, Op>] = &[ ... ];`
    if file_path.suffix == ".rs":
        rust_fsm_re = re.compile(
            r"const\s+([A-Z0-9_]+)\s*:\s*&\s*\[\s*TransitionRule\s*<\s*([^,>]+)\s*,\s*([^>]+)\s*>\s*\]\s*=\s*&\s*\["
        )
        for m in rust_fsm_re.finditer(text):
            open_pos = m.end() - 1
            if is_consumed(open_pos):
                continue
            block, end_pos, balanced = extract_balanced_block(text, open_pos, "[", "]")
            if not balanced:
                continue
            consumed_spans.append((open_pos, end_pos))
            base_line = text[:open_pos].count("\n") + 1
            const_name = m.group(1)
            state_type = m.group(2).strip()
            obj = infer_object_name(const_name, state_type, file_path.stem)
            module_name = file_path.stem
            for line_off, args, kv in parse_row_items(block):
                row = map_extracted_entry(
                    "transitions", {}, args, kv, f"{rel}:{base_line + line_off}", obj, module_name
                )
                if row:
                    found["transitions"].append(row)

        rust_route_re = re.compile(
            r"const\s+([A-Z0-9_]+_ROUTES)\s*:\s*&\s*\[\s*\(\s*&str\s*,\s*([^)]+)\s*\)\s*\]\s*=\s*&\s*\["
        )
        for m in rust_route_re.finditer(text):
            open_pos = m.end() - 1
            if is_consumed(open_pos):
                continue
            block, end_pos, balanced = extract_balanced_block(text, open_pos, "[", "]")
            if not balanced:
                continue
            consumed_spans.append((open_pos, end_pos))
            base_line = text[:open_pos].count("\n") + 1
            proto = m.group(1).lower()
            module_name = file_path.stem
            for line_off, args, kv in parse_row_items(block):
                row = map_extracted_entry(
                    "protocols",
                    {"dir": "route", "protocol": proto},
                    args,
                    kv,
                    f"{rel}:{base_line + line_off}",
                    proto,
                    module_name,
                )
                if row:
                    found["protocols"].append(row)

    return {k: v for k, v in found.items() if v}, parse_errors


def iter_code_files(root: Path, subpaths: Optional[Sequence[str]] = None) -> List[Path]:
    scan_roots = [root / p for p in subpaths] if subpaths else [root]
    files: List[Path] = []
    seen: Set[Path] = set()
    for sr in scan_roots:
        if sr.is_file() and sr.suffix in CODE_EXTS:
            rp = sr.resolve()
            if rp not in seen:
                seen.add(rp)
                files.append(sr)
        elif sr.is_dir():
            for dp, dns, fns in os.walk(sr):
                dns[:] = sorted(d for d in dns if d not in SKIP_DIRS)
                for fn in sorted(fns):
                    fp = Path(dp) / fn
                    if fp.suffix in CODE_EXTS:
                        rp = fp.resolve()
                        if rp not in seen:
                            seen.add(rp)
                            files.append(fp)
    return files


def extract_workspace_detailed(
    root: Path, subpaths: Optional[Sequence[str]] = None
) -> Tuple[Dict[str, List[Dict[str, str]]], List[Dict[str, str]]]:
    merged: Dict[str, List[Dict[str, str]]] = {k: [] for k in SECTION_SCHEMAS}
    errors: List[Dict[str, str]] = []
    for fp in iter_code_files(root, subpaths):
        part, errs = extract_from_file_detailed(root, fp)
        for k, rows in part.items():
            merged[k].extend(rows)
        errors.extend(errs)
    return merged, errors


def extract_workspace(root: Path, subpaths: Optional[Sequence[str]] = None) -> Dict[str, List[Dict[str, str]]]:
    merged, _ = extract_workspace_detailed(root, subpaths)
    return merged


# ---------------------------------------------------------------------------
# Loading .tables/ + Dual-Track No-Paradox Freshness
# ---------------------------------------------------------------------------


def list_table_files(root: Path) -> List[Path]:
    tdir = root / ".tables"
    if not tdir.is_dir():
        return []
    return sorted(p for p in tdir.rglob("*.md") if p.is_file())


def semantic_signature_set(tables: Dict[str, List[Dict[str, str]]]) -> Set[Tuple[str, Tuple[str, ...]]]:
    sigs: Set[Tuple[str, Tuple[str, ...]]] = set()
    for kind, cols in SEMANTIC_COMPARE_COLS.items():
        for r in tables.get(kind, []):
            norm = dict(r)
            normalize_row_defaults(kind, norm)
            sigs.add((kind, tuple(str(norm.get(c, "")).strip() for c in cols)))
    return sigs


def compute_file_freshness(
    root: Path,
    fp: Path,
    meta: Optional[Dict[str, Any]] = None,
    parsed_tables: Optional[Dict[str, List[Dict[str, str]]]] = None,
) -> Dict[str, Any]:
    rel = fp.relative_to(root).as_posix()
    text = ""
    if meta is None or parsed_tables is None:
        text = fp.read_text(encoding="utf-8", errors="ignore")
    if meta is None:
        meta, _ = parse_frontmatter(text)
    module = str(meta.get("module") or fp.stem)
    mode = str(meta.get("mode") or "manual").lower()
    updated_at = str(meta.get("updated_at") or "")
    verified_commit = str(meta.get("verified_commit") or "")
    source_paths = meta.get("source_paths") or []
    if isinstance(source_paths, str):
        source_paths = [source_paths]

    missing_paths = [sp for sp in source_paths if not (root / sp).exists()]
    if missing_paths:
        return {
            "file": rel,
            "module": module,
            "mode": mode,
            "status": "BROKEN_PATHS",
            "confidence": CONFIDENCE_TABLE["BROKEN_PATHS"],
            "updated_at": updated_at,
            "code_updated_at": "",
            "verified_commit": verified_commit,
            "source_paths": source_paths,
            "missing_paths": missing_paths,
            "dirty_files": [],
            "drift_detail": "",
        }

    # Track A: Extracted tables validate freshness by exact semantic equivalence against live code!
    # This eliminates the Git commit timestamp paradox (commit happens after extract --write).
    if mode == "extracted" and source_paths:
        if parsed_tables is None:
            parsed_tables = parse_markdown_tables(text, rel, module)
        file_sigs = semantic_signature_set(parsed_tables)
        live_part, live_errs = extract_workspace_detailed(root, source_paths)
        # Filter live rows belonging to this module if multiple modules share a path
        filtered_live: Dict[str, List[Dict[str, str]]] = {
            k: [r for r in rows if r.get("_module", module) == module] for k, rows in live_part.items()
        }
        if not any(filtered_live.values()) and any(live_part.values()):
            filtered_live = live_part
        live_sigs = semantic_signature_set(filtered_live)
        if not live_errs and file_sigs == live_sigs:
            status = "FRESH"
            drift = ""
        else:
            status = "STALE"
            added = len(live_sigs - file_sigs)
            removed = len(file_sigs - live_sigs)
            drift = f"semantic row drift (+{added}/-{removed} rows vs live code)"
            if live_errs:
                drift += f"; {len(live_errs)} parse error(s)"
        return {
            "file": rel,
            "module": module,
            "mode": mode,
            "status": status,
            "confidence": CONFIDENCE_TABLE[status],
            "updated_at": updated_at,
            "code_updated_at": max_mtime_iso(root, source_paths) or "",
            "verified_commit": verified_commit,
            "source_paths": source_paths,
            "missing_paths": [],
            "dirty_files": [],
            "drift_detail": drift,
        }

    # Track B: Manual / Overlay tables for non-compliant general code
    table_dt = parse_iso_ts(updated_at)
    if not source_paths:
        status = "FRESH" if table_dt else "UNSTAMPED"
        return {
            "file": rel,
            "module": module,
            "mode": mode,
            "status": status,
            "confidence": CONFIDENCE_TABLE[status],
            "updated_at": updated_at,
            "code_updated_at": "",
            "verified_commit": verified_commit,
            "source_paths": source_paths,
            "missing_paths": [],
            "dirty_files": [],
            "drift_detail": "",
        }

    git_ok = is_git_repo(root)
    dirty_files: List[str] = []
    code_updated_at = ""
    drift_detail = ""
    if git_ok:
        dirty_raw = run_git(root, ["status", "--porcelain", "--", *source_paths]) or ""
        dirty_files = [ln[3:].strip() for ln in dirty_raw.splitlines() if ln.strip()]
        code_updated_at = run_git(root, ["log", "-1", "--format=%cI", "--", *source_paths]) or ""

    # If verified_commit exists in Git, compare actual source diff since verified_commit (avoids commit-after-stamp paradox!)
    if git_ok and git_commit_exists(root, verified_commit):
        if not table_dt:
            status = "UNSTAMPED"
        elif dirty_files:
            status = "STALE"
            drift_detail = f"uncommitted changes in {', '.join(dirty_files)}"
        else:
            diff_names = run_git(root, ["diff", "--name-only", f"{verified_commit}..HEAD", "--", *source_paths])
            if diff_names is not None and diff_names == "":
                status = "FRESH"
            else:
                status = "STALE"
                changed = [x for x in (diff_names or "").splitlines() if x.strip()]
                drift_detail = f"changed since {verified_commit}: {', '.join(changed)}"
    else:
        if not code_updated_at:
            code_updated_at = max_mtime_iso(root, source_paths) or ""
        code_dt = parse_iso_ts(code_updated_at)
        if not table_dt:
            status = "UNSTAMPED"
        elif dirty_files:
            status = "STALE"
            drift_detail = f"uncommitted changes in {', '.join(dirty_files)}"
        elif code_dt and code_dt > table_dt:
            status = "STALE"
            drift_detail = f"source mtime/commit ({code_updated_at}) > table updated_at ({updated_at})"
        else:
            status = "FRESH"

    return {
        "file": rel,
        "module": module,
        "mode": mode,
        "status": status,
        "confidence": CONFIDENCE_TABLE[status],
        "updated_at": updated_at,
        "code_updated_at": code_updated_at,
        "verified_commit": verified_commit,
        "source_paths": source_paths,
        "missing_paths": [],
        "dirty_files": dirty_files,
        "drift_detail": drift_detail,
    }


def load_tables_store(
    root: Path, include_live: bool = False
) -> Tuple[Dict[str, List[Dict[str, str]]], List[Dict[str, Any]], List[Dict[str, str]]]:
    merged: Dict[str, List[Dict[str, str]]] = {k: [] for k in SECTION_SCHEMAS}
    file_statuses: List[Dict[str, Any]] = []
    parse_errors: List[Dict[str, str]] = []
    for fp in list_table_files(root):
        rel = fp.relative_to(root).as_posix()
        text = fp.read_text(encoding="utf-8", errors="ignore")
        meta, _ = parse_frontmatter(text)
        mod = str(meta.get("module") or fp.stem)
        parsed = parse_markdown_tables(text, rel, mod)
        fm_init = str(meta.get("initial_states") or "")
        fm_term = str(meta.get("terminal_states") or "")
        if fm_init or fm_term:
            for tr in parsed.get("transitions", []):
                if fm_init:
                    tr.setdefault("_initial", fm_init)
                if fm_term:
                    tr.setdefault("_terminal", fm_term)
        for k, rows in parsed.items():
            merged[k].extend(rows)
        file_statuses.append(compute_file_freshness(root, fp, meta, parsed))
    if include_live:
        live, parse_errors = extract_workspace_detailed(root)
        for k, rows in live.items():
            sem_cols = SEMANTIC_COMPARE_COLS[k]
            existing_by_sig = {tuple(str(r.get(c, "")).strip() for c in sem_cols): r for r in merged[k]}
            for r in rows:
                norm = dict(r)
                normalize_row_defaults(k, norm)
                sig = tuple(str(norm.get(c, "")).strip() for c in sem_cols)
                if sig not in existing_by_sig:
                    norm["_file"] = "(live-code)"
                    merged[k].append(norm)
                    existing_by_sig[sig] = norm
                else:
                    for meta_key in ("_initial", "_terminal"):
                        if norm.get(meta_key) and not existing_by_sig[sig].get(meta_key):
                            existing_by_sig[sig][meta_key] = norm[meta_key]
    return merged, file_statuses, parse_errors


# ---------------------------------------------------------------------------
# Mermaid model views
# ---------------------------------------------------------------------------


def mermaid_id(raw: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9_]", "_", raw.strip())
    if not cleaned or cleaned[0].isdigit():
        cleaned = "n_" + cleaned
    return cleaned


def render_mermaid_fsm(rows: Sequence[Dict[str, str]], obj_filter: Optional[str] = None) -> str:
    by_obj: Dict[str, List[Dict[str, str]]] = collections.defaultdict(list)
    for r in rows:
        obj = r.get("Object", "Entity")
        if obj_filter and obj.lower() != obj_filter.lower():
            continue
        by_obj[obj].append(r)
    if not by_obj:
        return 'flowchart TD\n    Empty["No matching transitions"]'
    lines = ["flowchart TD"]
    multi = len(by_obj) > 1
    for obj, edges in sorted(by_obj.items()):
        prefix = f"{mermaid_id(obj)}_" if multi else ""
        if multi:
            lines.append(f'    subgraph {mermaid_id(obj)}["{obj}"]')
        seen: Set[Tuple[str, str, str]] = set()
        for e in edges:
            frm, op, to = e.get("From", ""), e.get("Op", ""), e.get("To", "")
            guard = e.get("Guard", "-")
            emit = e.get("Emit", "-")
            lbl = op
            if guard and guard != "-":
                lbl += f" [{guard}]"
            if emit and emit != "-":
                lbl += f" / {emit}"
            key = (frm, lbl, to)
            if key in seen:
                continue
            seen.add(key)
            indent = "        " if multi else "    "
            lines.append(f'{indent}{prefix}{mermaid_id(frm)}["{frm}"] -->|"{lbl}"| {prefix}{mermaid_id(to)}["{to}"]')
        if multi:
            lines.append("    end")
    return "\n".join(lines)


def render_mermaid_relations(rows: Sequence[Dict[str, str]]) -> str:
    if not rows:
        return 'flowchart TD\n    Empty["No relations declared"]'
    lines = ["flowchart TD"]
    seen: Set[Tuple[str, str, str]] = set()
    for r in rows:
        frm, rel, to = r.get("From", ""), r.get("Relation", ""), r.get("To", "")
        card = r.get("Cardinality", "")
        label = f"{rel} ({card})" if card else rel
        key = (frm, label, to)
        if key in seen:
            continue
        seen.add(key)
        lines.append(f'    {mermaid_id(frm)}["{frm}"] -->|"{label}"| {mermaid_id(to)}["{to}"]')
    return "\n".join(lines)


def render_mermaid_events(rows: Sequence[Dict[str, str]]) -> str:
    if not rows:
        return 'flowchart TD\n    Empty["No events declared"]'
    lines = ["flowchart TD"]
    seen: Set[Tuple[str, str, str]] = set()
    for r in rows:
        prod = r.get("Producer", "") or "External"
        cons = r.get("Consumer", "") or "UNCONSUMED"
        ev = r.get("Event", "")
        mode = r.get("Mode", "")
        label = f"{ev} [{mode}]" if mode else ev
        key = (prod, label, cons)
        if key in seen:
            continue
        seen.add(key)
        lines.append(f'    {mermaid_id(prod)}["{prod}"] -->|"{label}"| {mermaid_id(cons)}["{cons}"]')
    return "\n".join(lines)


def find_paths_between(
    relations: Sequence[Dict[str, str]],
    events: Sequence[Dict[str, str]],
    src: str,
    dst: str,
    max_depth: int = 8,
) -> List[List[Tuple[str, str, str, str]]]:
    adj: Dict[str, List[Tuple[str, str, str]]] = collections.defaultdict(list)
    for r in relations:
        adj[r.get("From", "").lower()].append((r.get("To", ""), f"rel:{r.get('Relation', '')}", r.get("From", "")))
    for e in events:
        if e.get("Producer") and e.get("Consumer"):
            adj[e.get("Producer", "").lower()].append(
                (e.get("Consumer", ""), f"event:{e.get('Event', '')}[{e.get('Mode', '')}]", e.get("Producer", ""))
            )
    target = dst.lower()
    paths: List[List[Tuple[str, str, str, str]]] = []
    queue: collections.deque = collections.deque([(src.lower(), [], {src.lower()})])
    while queue:
        cur, path, visited = queue.popleft()
        if len(path) >= max_depth:
            continue
        for nxt_orig, label, cur_orig in adj.get(cur, []):
            nxt = nxt_orig.lower()
            step = (cur_orig, label, nxt_orig, label.split(":", 1)[0])
            if nxt == target:
                paths.append(path + [step])
            elif nxt not in visited:
                queue.append((nxt, path + [step], visited | {nxt}))
    return paths


# ---------------------------------------------------------------------------
# Tokenized State Classification & Two-Way Code Compliance Auditor
# ---------------------------------------------------------------------------


def tokenize_identifier(ident: str) -> List[str]:
    """Split CamelCase, snake_case, and kebab-case into exact lowercase words (so 'Unresolved' -> ['unresolved'], never matching 'resolved')."""
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", ident.strip())
    s = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", s)
    return [tok.lower() for tok in re.split(r"[^A-Za-z0-9]+", s) if tok]


def is_terminal_name(state: str, explicit_terminals: Optional[Set[str]] = None) -> bool:
    if explicit_terminals is not None and state.lower() in explicit_terminals:
        return True
    words = tokenize_identifier(state)
    return any(w in TERMINAL_WORD_TOKENS for w in words)


def is_initial_name(state: str, explicit_initials: Optional[Set[str]] = None) -> bool:
    if explicit_initials is not None and state.lower() in explicit_initials:
        return True
    words = tokenize_identifier(state)
    return any(w in INITIAL_WORD_TOKENS for w in words)


def is_test_file_path(rel: str) -> bool:
    parts = rel.lower().split("/")
    if any(p in ("tests", "test", "__tests__", "fixtures", "benches", "examples") for p in parts[:-1]):
        return True
    fname = parts[-1]
    return (
        fname in ("tests.rs", "test.rs")
        or fname.startswith("test_")
        or fname.endswith("_test.rs")
        or fname.endswith("_test.go")
        or fname.endswith("_test.py")
        or ".test." in fname
        or ".spec." in fname
    )


def scan_code_bypasses(root: Path, tables: Dict[str, List[Dict[str, str]]]) -> List[Dict[str, str]]:
    """
    Reverse-audit source code against declared Transitions tables to detect:
      - WILD_STATE_WRITE: direct mutation of `.status = ...` / `.state = ...` to known FSM states outside the FSM owner file.
      - WILD_STATE_BRANCH: hardcoded multi-state list membership checks bypassing enabled_operations.
    """
    warnings: List[Dict[str, str]] = []
    transitions = tables.get("transitions", [])
    if not transitions:
        return warnings

    known_states: Set[str] = set()
    owner_files: Set[str] = set()
    for r in transitions:
        for col in ("From", "To"):
            st = r.get(col, "").strip()
            if st and len(st) >= 3:
                known_states.add(st)
        src = r.get("Source", "")
        if ":" in src:
            owner_files.add(src.split(":", 1)[0])

    if not known_states:
        return warnings

    lower_to_canon = {s.lower(): s for s in known_states}
    # Snake-case variants too (e.g. InProgress -> in_progress)
    for s in list(known_states):
        sn = "_".join(tokenize_identifier(s))
        if len(sn) >= 3:
            lower_to_canon.setdefault(sn, s)

    state_alt = "|".join(re.escape(k) for k in sorted(lower_to_canon.keys(), key=len, reverse=True))
    # 1) Direct assignment to `.status` / `.state` outside owner files: `foo.status = TaskStatus::Running` or `foo.status = "running"`
    assign_re = re.compile(
        rf"\.\s*(?:status|state|lifecycle_state)\s*=(?!=)\s*(?:[A-Za-z0-9_]+::|[A-Za-z0-9_]+\.|['\"])?({state_alt})\b",
        flags=re.I,
    )
    # 2) Multi-state inline array check in JS/TS/Python: `['running', 'paused'].includes(...)` or `status in ('open', 'triaged')`
    multi_arr_re = re.compile(
        rf"[\[\(]\s*['\"]({state_alt})['\"]\s*,\s*['\"]({state_alt})['\"][^\n\]\)]*[\]\)]\s*(?:\.includes\b|\s*)",
        flags=re.I,
    )
    in_tuple_re = re.compile(
        rf"\b(?:status|state)\s+in\s+[\[\(\{{]\s*['\"]({state_alt})['\"]\s*,\s*['\"]({state_alt})['\"]",
        flags=re.I,
    )

    for fp in iter_code_files(root):
        rel = fp.relative_to(root).as_posix()
        if rel in owner_files or is_test_file_path(rel):
            continue
        if any(tok in rel.lower() for tok in ("table_engine", "_fsm_op", "op-table", "op_table")):
            continue
        try:
            text = fp.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        raw_lines = text.splitlines()
        cleaned = strip_line_comments(text)
        is_rust = fp.suffix == ".rs"
        pending_cfg_test = False
        cfg_test_depth: Optional[int] = None
        brace_depth = 0
        for idx, line in enumerate(cleaned.splitlines(), 1):
            raw_line = raw_lines[idx - 1] if idx - 1 < len(raw_lines) else line
            if is_rust:
                if "#[cfg(test)]" in raw_line:
                    pending_cfg_test = True
                open_braces = line.count("{")
                close_braces = line.count("}")
                if cfg_test_depth is not None:
                    brace_depth += open_braces - close_braces
                    if brace_depth <= cfg_test_depth:
                        cfg_test_depth = None
                    continue
                if pending_cfg_test:
                    if open_braces > 0:
                        cfg_test_depth = brace_depth
                        brace_depth += open_braces - close_braces
                        pending_cfg_test = False
                        if brace_depth <= cfg_test_depth:
                            cfg_test_depth = None
                    continue
                brace_depth += open_braces - close_braces
            m1 = assign_re.search(line)
            if m1:
                warnings.append(
                    {
                        "code": "WILD_STATE_WRITE",
                        "target": f"{rel}:{idx}",
                        "detail": f"direct state/status mutation to '{m1.group(1)}' outside FSM owner ({line.strip()[:90]})",
                    }
                )
                continue
            m2 = multi_arr_re.search(line)
            if m2 and ".includes" in line:
                warnings.append(
                    {
                        "code": "WILD_STATE_BRANCH",
                        "target": f"{rel}:{idx}",
                        "detail": f"inline multi-state array check [{m2.group(1)}, {m2.group(2)}] bypasses enabled_operations ({line.strip()[:90]})",
                    }
                )
                continue
            m3 = in_tuple_re.search(line)
            if m3:
                warnings.append(
                    {
                        "code": "WILD_STATE_BRANCH",
                        "target": f"{rel}:{idx}",
                        "detail": f"inline multi-state membership check ({m3.group(1)}, {m3.group(2)}) bypasses FSM table ({line.strip()[:90]})",
                    }
                )
    return warnings


DECISION_TABLE_DECL_RE = re.compile(
    r"^\s*(?:pub(?:\s*\([^)]*\))?\s+|export\s+)?(?:const|static)\s+([A-Za-z_][A-Za-z0-9_]*)\b(?!\s*fn\b)\s*(?::|=)"
)


def scan_orphan_decision_tables(root: Path) -> List[Dict[str, str]]:
    """
    Fitness function for `@table:decisions` declarations: every declared decision
    table must have at least one production consumer (outside comments, imports,
    re-exports and `#[cfg(test)]` blocks). Orphan tables are reported as errors so
    `audit --check-code --strict` fails before dead PDP declarations accumulate.
    """
    declarations: List[Tuple[str, str, int]] = []
    prod_sources: Dict[str, str] = {}
    for fp in iter_code_files(root):
        rel = fp.relative_to(root).as_posix()
        if is_test_file_path(rel):
            continue
        try:
            text = fp.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        lines = text.splitlines()
        if fp.suffix == ".rs":
            for idx, line in enumerate(lines):
                if line.strip() == "#[cfg(test)]":
                    lines = lines[:idx]
                    break
        prod_sources[rel] = "\n".join(lines)
        for idx, line in enumerate(lines):
            if "@table:decisions" not in line:
                continue
            for j in range(idx + 1, min(idx + 26, len(lines))):
                m = DECISION_TABLE_DECL_RE.match(lines[j])
                if m:
                    declarations.append((m.group(1), rel, j + 1))
                    break

    errors: List[Dict[str, str]] = []
    seen: Set[Tuple[str, str]] = set()
    for name, rel, line_no in declarations:
        if (rel, name) in seen:
            continue
        seen.add((rel, name))
        token_re = re.compile(r"\b" + re.escape(name) + r"\b")
        consumers = 0
        for srel, text in prod_sources.items():
            for idx, line in enumerate(text.splitlines(), 1):
                if not token_re.search(line):
                    continue
                if srel == rel and idx == line_no:
                    continue
                stripped = line.strip()
                if (
                    stripped.startswith("//")
                    or stripped.startswith("*")
                    or stripped.startswith("#!")
                    or stripped.startswith("use ")
                    or stripped.startswith("pub use ")
                    or re.match(r"^(?:pub(?:\([^)]*\))?\s+)?use\s+", stripped)
                ):
                    continue
                consumers += 1
        if consumers == 0:
            errors.append(
                {
                    "code": "ORPHAN_DECISION_TABLE",
                    "target": f"{rel}:{line_no}",
                    "detail": f"decision table '{name}' has no production consumer; remove it or wire a PEP consumer",
                }
            )
    return errors


def run_audit(
    tables: Dict[str, List[Dict[str, str]]],
    statuses: Sequence[Dict[str, Any]],
    parse_errors: Optional[Sequence[Dict[str, str]]] = None,
    root: Optional[Path] = None,
    check_code: bool = False,
) -> Dict[str, List[Dict[str, str]]]:
    errors: List[Dict[str, str]] = list(parse_errors or [])
    warnings: List[Dict[str, str]] = []

    # 1) Freshness / broken paths
    for st in statuses:
        if st["status"] == "BROKEN_PATHS":
            errors.append(
                {
                    "code": "BROKEN_SOURCE_PATH",
                    "target": st["file"],
                    "detail": f"missing source_paths: {', '.join(st['missing_paths'])}",
                }
            )
        elif st["status"] in ("STALE", "UNSTAMPED"):
            detail = st.get("drift_detail") or f"status={st['status']} table={st['updated_at'] or 'none'}"
            warnings.append(
                {
                    "code": "STALE_TABLE",
                    "target": st["file"],
                    "detail": detail,
                }
            )

    # 2) Duplicate key checks (Transitions key includes Guard so distinct guards on same (From, Op) are valid!)
    key_specs: Dict[str, Tuple[str, ...]] = {
        "objects": ("Object",),
        "transitions": ("Object", "From", "Op", "Guard"),
        "protocols": ("Direction", "Protocol", "WireKey"),
        "permissions": ("Actor", "Channel", "Target"),
        "config": ("Key",),
    }
    for kind, key_cols in key_specs.items():
        seen: Dict[Tuple[str, ...], str] = {}
        for r in tables.get(kind, []):
            norm = dict(r)
            normalize_row_defaults(kind, norm)
            key = tuple(norm.get(c, "").strip().lower() for c in key_cols)
            if not any(k for k in key if k != "-"):
                continue
            loc = norm.get("Source") or norm.get("_file") or kind
            if key in seen:
                errors.append(
                    {
                        "code": "DUPLICATE_TABLE_KEY",
                        "target": f"{kind}:{':'.join(key)}",
                        "detail": f"duplicate row at {loc} (first at {seen[key]})",
                    }
                )
            else:
                seen[key] = loc

    # 3) FSM dead-end & unreachable state checks (with exact word tokenization + explicit @table attributes)
    by_obj: Dict[str, List[Dict[str, str]]] = collections.defaultdict(list)
    obj_ops: Dict[str, Set[str]] = collections.defaultdict(set)
    all_declared_ops: Set[str] = set()
    for r in tables.get("transitions", []):
        obj = r.get("Object", "Entity")
        by_obj[obj].append(r)
        op_name = r.get("Op", "").strip().lower()
        if op_name:
            obj_ops[obj.lower()].add(op_name)
            all_declared_ops.add(op_name)

    for obj, edges in sorted(by_obj.items()):
        states: Set[str] = set()
        outgoing: Dict[str, Set[str]] = collections.defaultdict(set)
        incoming: Dict[str, Set[str]] = collections.defaultdict(set)
        explicit_initials: Set[str] = set()
        explicit_terminals: Set[str] = set()
        for e in edges:
            if e.get("_initial"):
                explicit_initials.update(x.strip().lower() for x in e["_initial"].split(",") if x.strip())
            if e.get("_terminal"):
                explicit_terminals.update(x.strip().lower() for x in e["_terminal"].split(",") if x.strip())
            frm, to = e.get("From", "").strip(), e.get("To", "").strip()
            if frm:
                states.add(frm)
            if to:
                states.add(to)
            if frm and to:
                outgoing[frm].add(to)
                incoming[to].add(frm)
        for st in sorted(states):
            if not outgoing.get(st) and not is_terminal_name(st, explicit_terminals or None):
                errors.append(
                    {
                        "code": "DEAD_END_STATE",
                        "target": f"{obj}.{st}",
                        "detail": f"non-terminal state '{st}' has zero outgoing transitions",
                    }
                )
            if not incoming.get(st) and not is_initial_name(st, explicit_initials or None):
                warnings.append(
                    {
                        "code": "UNREACHABLE_STATE",
                        "target": f"{obj}.{st}",
                        "detail": f"state '{st}' has zero incoming transitions (declare initial={st} if entry state)",
                    }
                )

    # 4) Event bus integrity (dead event, orphan consumer, async cycle)
    async_adj: Dict[str, Set[str]] = collections.defaultdict(set)
    for ev in tables.get("events", []):
        name = ev.get("Event", "")
        prod = ev.get("Producer", "").strip()
        cons = ev.get("Consumer", "").strip()
        mode = ev.get("Mode", "").strip().lower()
        if not cons:
            errors.append(
                {
                    "code": "DEAD_EVENT",
                    "target": name,
                    "detail": f"event '{name}' emitted by '{prod}' has no Consumer",
                }
            )
        if not prod:
            errors.append(
                {
                    "code": "ORPHAN_CONSUMER",
                    "target": name,
                    "detail": f"consumer '{cons}' listens to '{name}' with no Producer",
                }
            )
        if prod and cons and mode in ("async_queue", "webhook", "event"):
            async_adj[prod].add(cons)

    color: Dict[str, int] = {}
    cycle_reported: Set[Tuple[str, ...]] = set()

    def dfs(node: str, stack: List[str]) -> None:
        color[node] = 1
        stack.append(node)
        for nxt in sorted(async_adj.get(node, set())):
            if color.get(nxt, 0) == 1:
                idx = stack.index(nxt)
                cyc = tuple(stack[idx:] + [nxt])
                if cyc not in cycle_reported:
                    cycle_reported.add(cyc)
                    warnings.append(
                        {
                            "code": "ASYNC_EVENT_CYCLE",
                            "target": " -> ".join(cyc),
                            "detail": (
                                "An async producer-consumer cycle is not proof of an execution loop. "
                                "Trace correlated events and check repeat triggers, state changes, "
                                "idempotency and termination."
                            ),
                        }
                    )
            elif color.get(nxt, 0) == 0:
                dfs(nxt, stack)
        stack.pop()
        color[node] = 2

    for node in sorted(async_adj.keys()):
        if color.get(node, 0) == 0:
            dfs(node, [])

    # 5) Cross-table referential integrity (Objects <-> Relations, Decisions -> Transitions, Routes -> Permissions)
    declared_objs = {r.get("Object", "").strip().lower() for r in tables.get("objects", []) if r.get("Object")}
    if declared_objs:
        for r in tables.get("relations", []):
            for side in ("From", "To"):
                name = r.get(side, "").strip()
                if name and name.lower() not in declared_objs:
                    warnings.append(
                        {
                            "code": "UNDECLARED_OBJECT",
                            "target": name,
                            "detail": f"object '{name}' referenced in Relations is missing from Objects table",
                        }
                    )

    # Check Decisions referencing an Object that ALSO has Transitions: Op should exist in Transitions unless policy/noop
    policy_ops = {"noop", "none", "ignore", "retry", "backoff", "escalate", "abort", "drop", "-"}
    for d in tables.get("decisions", []):
        d_obj = d.get("Object", "").strip().lower()
        d_op = d.get("Op", "").strip()
        if d_obj in obj_ops and d_op and d_op.lower() not in obj_ops[d_obj] and d_op.lower() not in policy_ops:
            warnings.append(
                {
                    "code": "DANGLING_DECISION_OP",
                    "target": f"{d.get('Object')}.{d_op}",
                    "detail": f"Decision Op '{d_op}' at {d.get('Source') or d.get('_file')} is not in {d.get('Object')} Transitions",
                }
            )

    # Check Route -> Permissions coverage when Permissions table is actively used
    perms = tables.get("permissions", [])
    if perms:
        perm_targets = {p.get("Target", "").strip().lower() for p in perms if p.get("Target")}
        has_wildcard = "*" in perm_targets or any(t.endswith(".*") for t in perm_targets)
        for pr in tables.get("protocols", []):
            if pr.get("Direction", "").lower() != "route":
                continue
            wire = pr.get("WireKey", "").strip()
            top = pr.get("TargetOp", "").strip()
            candidates = {x.lower() for x in (wire, top) if x}
            if not candidates:
                continue
            covered = bool(candidates & perm_targets)
            if not covered and has_wildcard:
                for c in candidates:
                    prefix = c.split(".", 1)[0] + ".*"
                    if "*" in perm_targets or prefix in perm_targets:
                        covered = True
                        break
            if not covered:
                warnings.append(
                    {
                        "code": "UNPROTECTED_ROUTE_OP",
                        "target": wire or top,
                        "detail": f"route '{wire}' ({pr.get('Source') or pr.get('_file')}) has no matching entry in Permissions table",
                    }
                )

    # 6) Optional reverse code compliance scan (`--check-code`)
    if check_code and root is not None:
        warnings.extend(scan_code_bypasses(root, tables))
        errors.extend(scan_orphan_decision_tables(root))

    return {"errors": errors, "warnings": warnings}


# ---------------------------------------------------------------------------
# Reverse Discovery Probe for Non-Compliant General Codebases (`discover`)
# ---------------------------------------------------------------------------


def discover_codebase(root: Path, subpaths: Optional[Sequence[str]] = None) -> Dict[str, List[Dict[str, Any]]]:
    """Zero-dependency heuristic probe for general/legacy codebases without @table:* annotations."""
    enums: List[Dict[str, Any]] = []
    routes: List[Dict[str, Any]] = []
    events: List[Dict[str, Any]] = []

    rust_kt_enum_re = re.compile(r"\b(?:pub\s+)?enum\s+([A-Za-z0-9_]*(?:Status|State|Phase|Stage|Mode))\s*\{([^}]{1,800})\}", re.S)
    ts_union_re = re.compile(
        r"\b(?:export\s+)?type\s+([A-Za-z0-9_]*(?:Status|State|Phase|Stage))\s*=\s*([^;\n]{4,300})"
    )
    py_enum_re = re.compile(
        r"(?m)^class\s+([A-Za-z0-9_]*(?:Status|State|Phase|Stage))\s*\([^)]*Enum[^)]*\)\s*:\s*((?:\n[ \t]+[^\n]+)+)"
    )

    py_route_re = re.compile(r"@([A-Za-z0-9_]+)\.(get|post|put|delete|patch|route)\(\s*['\"]([^'\"]+)['\"]")
    js_route_re = re.compile(r"(?<![@\w])(?:app|router|server)\.(get|post|put|delete|patch)\(\s*['\"]([^'\"]+)['\"]")
    axum_route_re = re.compile(r"\.route\(\s*\"([^\"]+)\"\s*,\s*([a-z_]+)\s*\(\s*([A-Za-z0-9_:]+)\s*\)")
    go_route_re = re.compile(r"\b(?:HandleFunc|GET|POST|PUT|DELETE)\(\s*\"([^\"]+)\"\s*,\s*([A-Za-z0-9_.]+)")

    emit_re = re.compile(r"\.\s*(emit|publish|dispatch_event)\(\s*['\"]([A-Za-z0-9_.:-]+)['\"]")
    sub_re = re.compile(r"\.\s*(subscribe|on|addEventListener)\(\s*['\"]([A-Za-z0-9_.:-]+)['\"]")

    for fp in iter_code_files(root, subpaths):
        rel = fp.relative_to(root).as_posix()
        if is_test_file_path(rel):
            continue
        try:
            text = fp.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue

        # 1) State enums
        for m in rust_kt_enum_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            body = strip_line_comments(m.group(2))
            variants = [
                v.strip().split("(")[0].split("{")[0].split("=")[0].strip()
                for v in body.split(",")
                if v.strip() and re.match(r"^[A-Z][A-Za-z0-9_]*", v.strip())
            ]
            if variants:
                enums.append({"name": m.group(1), "object": infer_object_name("", m.group(1), fp.stem), "variants": variants[:16], "source": f"{rel}:{ln}"})

        for m in ts_union_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            variants = re.findall(r"['\"]([A-Za-z0-9_.-]+)['\"]", m.group(2))
            if len(variants) >= 2:
                enums.append({"name": m.group(1), "object": infer_object_name("", m.group(1), fp.stem), "variants": variants[:16], "source": f"{rel}:{ln}"})

        for m in py_enum_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            variants = re.findall(r"(?m)^[ \t]+([A-Za-z0-9_]+)\s*=", m.group(2))
            if variants:
                enums.append({"name": m.group(1), "object": infer_object_name("", m.group(1), fp.stem), "variants": variants[:16], "source": f"{rel}:{ln}"})

        # 2) HTTP / RPC routes
        for m in py_route_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            routes.append({"method": m.group(2).upper(), "path": m.group(3), "handler": m.group(1), "source": f"{rel}:{ln}"})
        for m in js_route_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            routes.append({"method": m.group(1).upper(), "path": m.group(2), "handler": fp.stem, "source": f"{rel}:{ln}"})
        for m in axum_route_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            routes.append({"method": m.group(2).upper(), "path": m.group(1), "handler": clean_symbol(m.group(3)), "source": f"{rel}:{ln}"})
        for m in go_route_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            routes.append({"method": "HTTP", "path": m.group(1), "handler": clean_symbol(m.group(2)), "source": f"{rel}:{ln}"})

        # 3) Event emitters / subscribers
        for m in emit_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            events.append({"role": "producer", "event": m.group(2), "module": fp.stem, "source": f"{rel}:{ln}"})
        for m in sub_re.finditer(text):
            ln = text[: m.start()].count("\n") + 1
            events.append({"role": "consumer", "event": m.group(2), "module": fp.stem, "source": f"{rel}:{ln}"})

    return {"enums": enums, "routes": routes, "events": events}


# ---------------------------------------------------------------------------
# CLI Subcommand Handlers
# ---------------------------------------------------------------------------


def cmd_init(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    tdir = root / ".tables"
    mdir = tdir / "modules"
    mdir.mkdir(parents=True, exist_ok=True)
    now = utc_now_iso()
    commit = git_head_short(root)

    templates = {
        "objects.md": ("objects", "objects", "Global Objects & Authority Stores"),
        "relations.md": ("relations", "relations", "Global Object Relations"),
        "protocols.md": ("protocols", "protocols", "Boundary Protocols, Routes & UI Tables"),
        "events.md": ("events", "events", "Sync & Async Event Bus"),
        "permissions.md": ("permissions", "permissions", "Role x Channel Permission Matrix"),
        "resources.md": ("resources", "resources", "Resources, Concurrency & Config"),
    }
    created: List[str] = []
    skipped: List[str] = []
    for fname, (mod, kind, title) in templates.items():
        fp = tdir / fname
        if fp.exists() and not args.force:
            skipped.append(fp.relative_to(root).as_posix())
            continue
        meta = {
            "module": mod,
            "mode": "manual",
            "updated_at": now,
            "verified_commit": commit or "none",
            "source_paths": [],
        }
        sec_title, cols = SECTION_SCHEMAS[kind]
        content = (
            render_frontmatter(meta)
            + f"\n\n# {title}\n\n## {sec_title}\n\n"
            + "| "
            + " | ".join(cols)
            + " |\n| "
            + " | ".join("---" for _ in cols)
            + " |\n"
        )
        if kind == "resources":
            _, ccols = SECTION_SCHEMAS["config"]
            content += (
                "\n## Config\n\n| "
                + " | ".join(ccols)
                + " |\n| "
                + " | ".join("---" for _ in ccols)
                + " |\n"
            )
        fp.write_text(content, encoding="utf-8")
        created.append(fp.relative_to(root).as_posix())
    print(json.dumps({"ok": True, "created": created, "skipped": skipped}, ensure_ascii=False, indent=2))
    return 0


def cmd_discover(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    subpaths = [p.strip() for p in args.paths.split(",") if p.strip()] if args.paths else None
    found = discover_codebase(root, subpaths)

    draft_path = ""
    if args.write_draft:
        mdir = root / ".tables" / "modules"
        mdir.mkdir(parents=True, exist_ok=True)
        fp = mdir / f"{args.module}.md"
        src_files = sorted(
            {
                item["source"].split(":", 1)[0]
                for group in found.values()
                for item in group
                if ":" in item.get("source", "")
            }
        )
        meta = {
            "module": args.module,
            "mode": "manual",
            "updated_at": utc_now_iso(),
            "verified_commit": git_head_short(root) or "none",
            "source_paths": src_files,
        }
        obj_rows = [
            {
                "Object": e["object"],
                "IdField": "id",
                "AuthorityStore": "TODO",
                "DerivedViews": "-",
                "Owner": e["source"].split(":", 1)[0],
                "Stateful": "yes (" + ", ".join(e["variants"][:6]) + ")",
            }
            for e in found["enums"]
        ]
        proto_rows = [
            {
                "Direction": "route",
                "Protocol": "http",
                "WireKey": f"{r['method']} {r['path']}",
                "Canonical": r["handler"],
                "TargetOp": r["handler"],
                "Source": r["source"],
            }
            for r in found["routes"]
        ]
        by_ev: Dict[str, Dict[str, str]] = {}
        for ev in found["events"]:
            rec = by_ev.setdefault(
                ev["event"],
                {
                    "Event": ev["event"],
                    "Mode": "async_queue",
                    "Producer": "",
                    "Consumer": "",
                    "TargetOp": "TODO",
                    "Coalesce": "none",
                    "OnFailure": "TODO",
                    "Source": ev["source"],
                },
            )
            if ev["role"] == "producer" and not rec["Producer"]:
                rec["Producer"] = ev["module"]
            elif ev["role"] == "consumer" and not rec["Consumer"]:
                rec["Consumer"] = ev["module"]

        parts = [render_frontmatter(meta), f"\n# Discovered Engineering Map: {args.module}\n"]
        if obj_rows:
            parts.append(f"## Objects\n\n{render_md_table('objects', obj_rows)}\n")
        if proto_rows:
            parts.append(f"## Protocols\n\n{render_md_table('protocols', proto_rows)}\n")
        if by_ev:
            parts.append(f"## Events\n\n{render_md_table('events', list(by_ev.values()))}\n")
        fp.write_text("\n".join(parts), encoding="utf-8")
        draft_path = fp.relative_to(root).as_posix()

    if args.json:
        print(json.dumps({"ok": True, "discovered": found, "draft": draft_path or None}, ensure_ascii=False, indent=2))
        return 0

    print(
        f"Discovered in {root}: {len(found['enums'])} state enums, "
        f"{len(found['routes'])} routes, {len(found['events'])} event hooks"
    )
    for e in found["enums"]:
        print(f"  [ENUM]  {e['object']} ({e['name']}) -> {', '.join(e['variants'])} @ {e['source']}")
    for r in found["routes"][:30]:
        print(f"  [ROUTE] {r['method']} {r['path']} -> {r['handler']} @ {r['source']}")
    for ev in found["events"][:30]:
        print(f"  [EVENT] {ev['role']:8s} {ev['event']} ({ev['module']}) @ {ev['source']}")
    if draft_path:
        print(f"\nWrote local overlay draft: {draft_path}")
    return 0


def cmd_extract(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    subpaths = [p.strip() for p in args.paths.split(",") if p.strip()] if args.paths else None
    extracted, parse_errors = extract_workspace_detailed(root, subpaths)
    counts = {k: len(v) for k, v in extracted.items() if v}

    if args.write:
        mdir = root / ".tables" / "modules"
        mdir.mkdir(parents=True, exist_ok=True)
        now = utc_now_iso()
        commit = git_head_short(root) or "none"
        by_mod: Dict[str, Dict[str, List[Dict[str, str]]]] = collections.defaultdict(
            lambda: {k: [] for k in SECTION_SCHEMAS}
        )
        mod_sources: Dict[str, Set[str]] = collections.defaultdict(set)
        for kind, rows in extracted.items():
            for r in rows:
                mod = r.get("_module", "extracted")
                by_mod[mod][kind].append(r)
                src = r.get("Source", "")
                if ":" in src:
                    mod_sources[mod].add(src.split(":", 1)[0])
        written: List[str] = []
        for mod, sections in sorted(by_mod.items()):
            fp = mdir / f"{mod}.md"
            inits = sorted({x.strip() for r in sections["transitions"] for x in r.get("_initial", "").split(",") if x.strip()})
            terms = sorted({x.strip() for r in sections["transitions"] for x in r.get("_terminal", "").split(",") if x.strip()})
            meta: Dict[str, Any] = {
                "module": mod,
                "mode": "extracted",
                "updated_at": now,
                "verified_commit": commit,
                "source_paths": sorted(mod_sources[mod]),
            }
            if inits:
                meta["initial_states"] = ",".join(inits)
            if terms:
                meta["terminal_states"] = ",".join(terms)
            parts = [render_frontmatter(meta), f"\n# Module: {mod}\n"]
            for kind, rows in sections.items():
                if not rows:
                    continue
                sec_title, _ = SECTION_SCHEMAS[kind]
                parts.append(f"## {sec_title}\n\n{render_md_table(kind, rows)}\n")
            if sections["transitions"]:
                parts.append(f"## State transitions\n\n```mermaid\n{render_mermaid_fsm(sections['transitions'])}\n```\n")
            fp.write_text("\n".join(parts), encoding="utf-8")
            written.append(fp.relative_to(root).as_posix())
        payload: Dict[str, Any] = {"ok": len(parse_errors) == 0, "counts": counts, "written": written}
        if parse_errors:
            payload["parseErrors"] = parse_errors
        print(json.dumps(payload, ensure_ascii=False, indent=2))
        return 1 if (args.strict and parse_errors) else 0

    if args.json:
        print(
            json.dumps(
                {
                    "ok": len(parse_errors) == 0,
                    "counts": counts,
                    "parseErrors": parse_errors,
                    "tables": {k: v for k, v in extracted.items() if v},
                },
                ensure_ascii=False,
                indent=2,
            )
        )
        return 1 if (args.strict and parse_errors) else 0

    print(f"Extracted tables from {root}: {counts}")
    for err in parse_errors:
        print(f"  [PARSE_ERROR] {err['target']} | {err['detail']}", file=sys.stderr)
    for kind, rows in extracted.items():
        if not rows:
            continue
        sec_title, _ = SECTION_SCHEMAS[kind]
        print(f"\n## {sec_title} ({len(rows)})\n")
        print(render_md_table(kind, rows))
    return 1 if (args.strict and parse_errors) else 0


def cmd_status(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    files = list_table_files(root)
    if not files:
        print(
            json.dumps(
                {"ok": True, "status": "NO_TABLES_DIR", "hint": "use `--live` / `context` or run `discover --write-draft`"},
                ensure_ascii=False,
                indent=2,
            )
        )
        return 0
    statuses = [compute_file_freshness(root, fp) for fp in files]
    if args.module:
        statuses = [s for s in statuses if s["module"].lower() == args.module.lower()]
    if args.json:
        print(json.dumps({"ok": True, "files": statuses}, ensure_ascii=False, indent=2))
        return 0

    print("| Module | Mode | Status | Confidence | Drift / Detail | File |")
    print("| --- | --- | --- | --- | --- | --- |")
    for s in statuses:
        detail = s.get("drift_detail") or s.get("verified_commit") or "-"
        print(f"| {s['module']} | {s['mode']} | {s['status']} | {s['confidence']} | {detail} | {s['file']} |")
    if args.module:
        for s in statuses:
            if s["status"] == "STALE" and s["verified_commit"] and s["source_paths"] and is_git_repo(root):
                if git_commit_exists(root, s["verified_commit"]):
                    diff_stat = run_git(
                        root,
                        ["diff", "--stat", f"{s['verified_commit']}..HEAD", "--", *s["source_paths"]],
                    )
                    if diff_stat:
                        print(f"\nGit diff since {s['verified_commit']} for {s['module']}:\n{diff_stat}")
            if s["dirty_files"]:
                print(f"\nUncommitted changes in {s['module']}: {', '.join(s['dirty_files'])}")
    return 0


def cmd_context(args: argparse.Namespace) -> int:
    """One-shot fused engineering structure slice (merges live @table:* code + local .tables/ overlays)."""
    root = Path(args.root).resolve()
    tables, statuses, parse_errors = load_tables_store(root, include_live=True)
    needle = args.touch.strip().lower()

    # Determine matching objects & modules from needle (can be an Object name, module name, or file path)
    matched_objects: Set[str] = set()
    for kind, rows in tables.items():
        for r in rows:
            src = str(r.get("Source", "")).lower()
            mod = str(r.get("_module", "")).lower()
            objs_in_row = [
                str(r.get(c, "")).strip()
                for c in ("Object", "From", "To", "Producer", "Consumer")
                if r.get(c)
            ]
            if needle in src or needle == mod or any(needle == o.lower() for o in objs_in_row):
                for o in objs_in_row:
                    if needle == o.lower() or needle in src or needle == mod:
                        matched_objects.add(o.lower())

    if not matched_objects and needle:
        matched_objects.add(needle)

    slice_tables: Dict[str, List[Dict[str, str]]] = {}
    for kind in SECTION_SCHEMAS:
        kept = []
        for r in tables.get(kind, []):
            hay_fields = [
                str(r.get(c, ""))
                for c in ("Object", "From", "To", "Owner", "Producer", "Consumer", "Canonical", "Target", "Op", "TargetOp", "Source", "_module")
            ]
            hay = " ".join(hay_fields).lower()
            if needle in hay or any(re.search(rf"\b{re.escape(mo)}\b", hay) for mo in matched_objects):
                kept.append(r)
        if kept:
            slice_tables[kind] = kept

    rel_statuses = [
        s
        for s in statuses
        if needle in s["module"].lower()
        or needle in s["file"].lower()
        or any(needle in sp.lower() for sp in s.get("source_paths", []))
    ]

    if args.json:
        print(
            json.dumps(
                {
                    "touch": args.touch,
                    "matchedObjects": sorted(matched_objects),
                    "freshness": rel_statuses,
                    "parseErrors": parse_errors,
                    "slice": slice_tables,
                },
                ensure_ascii=False,
                indent=2,
            )
        )
        return 0

    print(f"# Engineering Structure Context: `{args.touch}`")
    if rel_statuses:
        st_summary = ", ".join(f"{s['module']}={s['status']}({s['confidence']})" for s in rel_statuses)
        print(f"Overlay Freshness: {st_summary}")
    else:
        print("Source Mode: Live code extraction + global .tables/ (no local module overlay)")
    if parse_errors:
        print(f"Parse Warnings: {len(parse_errors)} @table:* parse error(s) detected!")

    if not slice_tables:
        print(f"\nNo table entries matched '{args.touch}'. Run `discover --root .` for non-compliant code.")
        return 0

    for kind, rows in slice_tables.items():
        sec_title, _ = SECTION_SCHEMAS[kind]
        print(f"\n## {sec_title} ({len(rows)})\n")
        print(render_md_table(kind, rows))
    return 0


def cmd_query(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    tables, statuses, _ = load_tables_store(root, include_live=args.live)

    if args.from_obj and args.to_obj:
        paths = find_paths_between(tables["relations"], tables["events"], args.from_obj, args.to_obj)
        if args.json:
            print(json.dumps({"from": args.from_obj, "to": args.to_obj, "paths": paths}, ensure_ascii=False, indent=2))
            return 0
        if not paths:
            print(f"No relation/event path found from {args.from_obj} to {args.to_obj}.")
            return 0
        print(f"Paths from {args.from_obj} -> {args.to_obj} ({len(paths)} found):")
        for idx, path in enumerate(paths, 1):
            chain = " -> ".join([path[0][0]] + [f"[{lbl}] {nxt}" for _, lbl, nxt, _ in path])
            print(f"  {idx}. {chain}")
        return 0

    kinds = [args.kind.lower()] if args.kind else list(SECTION_SCHEMAS.keys())
    matched: Dict[str, List[Dict[str, str]]] = {}
    obj_q = args.object.lower() if args.object else None
    mod_q = args.module.lower() if args.module else None
    op_q = args.op.lower() if args.op else None

    for k in kinds:
        if k not in SECTION_SCHEMAS:
            continue
        rows = tables.get(k, [])
        filtered = []
        for r in rows:
            if mod_q and r.get("_module", "").lower() != mod_q:
                continue
            if obj_q:
                hay = " ".join(
                    str(r.get(c, ""))
                    for c in ("Object", "From", "To", "Owner", "Producer", "Consumer", "Canonical", "Target")
                ).lower()
                if obj_q not in hay:
                    continue
            if op_q:
                hay = " ".join(str(r.get(c, "")) for c in ("Op", "TargetOp", "WireKey", "Target", "Event")).lower()
                if op_q not in hay:
                    continue
            filtered.append(r)
        if filtered:
            matched[k] = filtered

    if args.json:
        print(json.dumps({"matched": matched, "statuses": statuses}, ensure_ascii=False, indent=2))
        return 0

    if statuses:
        stale = [s["module"] for s in statuses if s["status"] != "FRESH"]
        print(
            f"Table freshness: {len(statuses) - len(stale)}/{len(statuses)} FRESH"
            + (f" (STALE: {', '.join(stale)})" if stale else "")
        )
    if not matched:
        print("No matching rows found. Tip: pass `--live` or use `context --touch <target>`.")
        return 0
    for k, rows in matched.items():
        sec_title, _ = SECTION_SCHEMAS[k]
        print(f"\n## {sec_title} ({len(rows)})\n")
        print(render_md_table(k, rows))
    return 0


def cmd_dag(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    tables, _, _ = load_tables_store(root, include_live=args.live)
    view = args.view.lower()

    if view == "objects":
        print(render_mermaid_relations(tables["relations"]))
    elif view == "fsm":
        print(render_mermaid_fsm(tables["transitions"], obj_filter=args.object))
    elif view == "events":
        print(render_mermaid_events(tables["events"]))
    elif view == "chain":
        if not args.from_obj or not args.to_obj:
            print("Error: --view chain requires --from and --to", file=sys.stderr)
            return 2
        paths = find_paths_between(tables["relations"], tables["events"], args.from_obj, args.to_obj)
        if not paths:
            print(f'flowchart TD\n    Empty["No path from {args.from_obj} to {args.to_obj}"]')
            return 0
        lines = ["flowchart TD"]
        seen: Set[Tuple[str, str, str]] = set()
        for path in paths:
            for frm, lbl, nxt, _ in path:
                if (frm, lbl, nxt) not in seen:
                    seen.add((frm, lbl, nxt))
                    lines.append(f'    {mermaid_id(frm)}["{frm}"] -->|"{lbl}"| {mermaid_id(nxt)}["{nxt}"]')
        print("\n".join(lines))
    else:
        print("```mermaid")
        print(render_mermaid_relations(tables["relations"]))
        print("```\n")
        if tables["events"]:
            print("```mermaid")
            print(render_mermaid_events(tables["events"]))
            print("```\n")
        if tables["transitions"]:
            print("```mermaid")
            print(render_mermaid_fsm(tables["transitions"], obj_filter=args.object))
            print("```")
    return 0


def cmd_audit(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    tables, statuses, parse_errors = load_tables_store(root, include_live=args.live or args.check_code)
    report = run_audit(tables, statuses, parse_errors=parse_errors, root=root, check_code=args.check_code)
    summary = {
        "ok": len(report["errors"]) == 0,
        "errorCount": len(report["errors"]),
        "warningCount": len(report["warnings"]),
        "errors": report["errors"],
        "warnings": report["warnings"],
    }
    if args.json:
        print(json.dumps(summary, ensure_ascii=False, indent=2))
    else:
        print(f"Audit result: {summary['errorCount']} errors, {summary['warningCount']} warnings")
        for e in report["errors"]:
            print(f"  [ERROR] {e['code']} | {e['target']} | {e['detail']}")
        for w in report["warnings"]:
            print(f"  [WARN]  {w['code']} | {w['target']} | {w['detail']}")
    if args.strict and report["errors"]:
        return 1
    return 0


def cmd_stamp(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    now = utc_now_iso()
    commit = git_head_short(root) or "none"
    targets = [Path(p) if Path(p).is_absolute() else (root / p) for p in args.files]
    if not targets:
        targets = list_table_files(root)
    stamped: List[str] = []
    for fp in targets:
        if not fp.is_file():
            print(f"Error: file not found: {fp}", file=sys.stderr)
            return 2
        text = fp.read_text(encoding="utf-8")
        meta, body = parse_frontmatter(text)
        meta.setdefault("module", fp.stem)
        meta.setdefault("mode", "manual")
        meta["updated_at"] = now
        meta["verified_commit"] = commit
        meta.setdefault("source_paths", [])
        fp.write_text(render_frontmatter(meta) + "\n" + body.lstrip("\n"), encoding="utf-8")
        stamped.append(fp.relative_to(root).as_posix() if fp.is_relative_to(root) else str(fp))
    print(json.dumps({"ok": True, "updated_at": now, "verified_commit": commit, "stamped": stamped}, ensure_ascii=False, indent=2))
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="Table-Driven Architecture CLI (@table:* code truth + .tables/ local overlay)")
    sub = p.add_subparsers(dest="cmd", required=True)

    p_init = sub.add_parser("init", help="Scaffold .tables/ templates in project root")
    p_init.add_argument("--root", default=".", help="Project root directory")
    p_init.add_argument("--force", action="store_true", help="Overwrite existing template files")
    p_init.set_defaults(func=cmd_init)

    p_disc = sub.add_parser("discover", help="Reverse-probe non-compliant general code into a .tables/ draft")
    p_disc.add_argument("--root", default=".", help="Project root directory")
    p_disc.add_argument("--paths", default="", help="Comma-separated subpaths to scan")
    p_disc.add_argument("--write-draft", action="store_true", help="Write discovered tables to .tables/modules/<module>.md")
    p_disc.add_argument("--module", default="discovered-draft", help="Target module name when --write-draft is set")
    p_disc.add_argument("--json", action="store_true", help="Output JSON")
    p_disc.set_defaults(func=cmd_discover)

    p_ext = sub.add_parser("extract", help="Extract tables directly from compliant source code")
    p_ext.add_argument("--root", default=".", help="Project root directory")
    p_ext.add_argument("--paths", default="", help="Comma-separated subpaths to scan")
    p_ext.add_argument("--write", action="store_true", help="Write/refresh .tables/modules/<module>.md")
    p_ext.add_argument("--strict", action="store_true", help="Exit 1 if any @table:* parse error occurs")
    p_ext.add_argument("--json", action="store_true", help="Output JSON")
    p_ext.set_defaults(func=cmd_extract)

    p_st = sub.add_parser("status", help="Check .tables/ dual-track freshness & confidence against code")
    p_st.add_argument("--root", default=".", help="Project root directory")
    p_st.add_argument("--module", default="", help="Filter single module and show git diff --stat")
    p_st.add_argument("--json", action="store_true", help="Output JSON")
    p_st.set_defaults(func=cmd_status)

    p_ctx = sub.add_parser("context", help="One-shot engineering structure slice (merges live code + .tables/ overlay)")
    p_ctx.add_argument("--root", default=".", help="Project root directory")
    p_ctx.add_argument("--touch", required=True, help="Target Object name, module name, or file path")
    p_ctx.add_argument("--json", action="store_true", help="Output JSON")
    p_ctx.set_defaults(func=cmd_context)

    p_q = sub.add_parser("query", help="Query linked table slices by goal/object/op/path")
    p_q.add_argument("--root", default=".", help="Project root directory")
    p_q.add_argument("--object", default="", help="Filter by Object name")
    p_q.add_argument("--module", default="", help="Filter by module name")
    p_q.add_argument("--kind", default="", help="Filter by table kind")
    p_q.add_argument("--op", default="", help="Reverse-lookup by Operation/Route/Event name")
    p_q.add_argument("--from", dest="from_obj", default="", help="Path source Object")
    p_q.add_argument("--to", dest="to_obj", default="", help="Path target Object")
    p_q.add_argument("--live", action="store_true", help="Merge live extracted code tables")
    p_q.add_argument("--json", action="store_true", help="Output JSON")
    p_q.set_defaults(func=cmd_query)

    p_dag = sub.add_parser("dag", help="Generate Mermaid flowchart TD from tables")
    p_dag.add_argument("--root", default=".", help="Project root directory")
    p_dag.add_argument("--view", default="all", choices=["objects", "fsm", "events", "chain", "all"])
    p_dag.add_argument("--object", default="", help="Filter FSM DAG to one Object")
    p_dag.add_argument("--from", dest="from_obj", default="", help="Chain start Object")
    p_dag.add_argument("--to", dest="to_obj", default="", help="Chain end Object")
    p_dag.add_argument("--live", action="store_true", help="Include live extracted code tables")
    p_dag.set_defaults(func=cmd_dag)

    p_aud = sub.add_parser("audit", help="Two-way audit: table completeness/cross-table integrity + code bypass scan")
    p_aud.add_argument("--root", default=".", help="Project root directory")
    p_aud.add_argument("--live", action="store_true", help="Include live extracted code tables")
    p_aud.add_argument("--check-code", action="store_true", help="Reverse-scan code for wild state writes & UI branches bypassing tables")
    p_aud.add_argument("--strict", action="store_true", help="Exit 1 if any error is found")
    p_aud.add_argument("--json", action="store_true", help="Output JSON")
    p_aud.set_defaults(func=cmd_audit)

    p_stamp = sub.add_parser("stamp", help="Refresh updated_at and verified_commit on .tables/*.md files")
    p_stamp.add_argument("--root", default=".", help="Project root directory")
    p_stamp.add_argument("files", nargs="*", help="Target .tables/*.md files (default: all)")
    p_stamp.set_defaults(func=cmd_stamp)

    return p


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
