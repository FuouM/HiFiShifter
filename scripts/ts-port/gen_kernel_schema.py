#!/usr/bin/env python3
"""Generates the TypeScript serde schema of the kernel types the TS backend reads and writes.

Why: the TS backend (docs/plans/2026-12-20-ts-port.md) must read and write the same project
files and IPC payloads as the Rust kernel. Field names, wire renames, aliases, defaults, skip
rules and number widths (f32 vs f64, integer vs float) all decide what a file opens to. This
script reads them from the Rust sources so the TS side cannot drift silently:

    python3 scripts/ts-port/gen_kernel_schema.py          # rewrite the generated file
    python3 scripts/ts-port/gen_kernel_schema.py --check  # exit 1 if it is out of date

Output: frontend/src/tsBackend/serde/kernelSchema.gen.ts (schema data) and kernelTypes.gen.ts
(TS interfaces); `kernelSchema.gen.ts` re-exports the types.

What it understands: structs with named fields; enums with unit, newtype and struct variants
(externally tagged, `tag = "..."` internally tagged, `#[serde(other)]`, `#[default]`);
`rename_all`, `rename`, `alias`, `default`, `default = "fn"`, `skip`, `skip_serializing`,
`skip_deserializing`, `skip_serializing_if = "..."`, `with = "..."`, container `default` and
`deny_unknown_fields`. Types with a hand-written `Deserialize` / `Serialize` impl, `from =`,
or `untagged` must be listed in MANUAL_CODECS; the TS side registers a codec for each.
Default functions and skip predicates map through DEFAULT_FNS / SKIP_FNS; an unknown one is
an error, so a new Rust default can't be missed.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
KERNEL_SRC = REPO / "backend/hifishifter-kernel/src"
OUT = REPO / "frontend/src/tsBackend/serde/kernelSchema.gen.ts"
OUT_TYPES = REPO / "frontend/src/tsBackend/serde/kernelTypes.gen.ts"

# Types the TS backend (de)serializes, and everything they reach.
ROOTS = [
    "ProjectFile",
    "TimelineStatePayload",
    "PlaybackStatePayload",
    # Edit-command arguments (stage D).
    "ClipStatePatch",
    "MoveClipPayload",
    "LinkedParamCurvesPayload",
    "DuplicateClipsBulkPayload",
    "CreateClipsBulkPayload",
    # Settings (stage G).
    "AppConfig",
    # Source files and takes from media (stage D2c-4).
    "CheckSourceFilesChangedPayload",
    "SearchSourceFileMatchesPayload",
    "SearchSourceFileMode",
    "FakeStereoScanPayload",
    # Parameter block commands (stage D2c-5).
    "ParamBlockCurvePatch",
    "SelectionFrameRange",
    "MidiEditPatch",
    "MidiTakeSnapshot",
    "MidiTakeInit",
    "BakePitchSourceRequest",
    "BakePitchSourceOutcome",
    "AttachPitchSourceRequest",
    "AttachPitchSourceOutcome",
    "TempoPointPayload",
    "CustomScale",
    # Export (stage F3).
    "OutputSpec",
]

# Types with a hand-written `impl Deserialize`; the TS side hand-writes the decoder too
# (frontend/src/tsBackend/serde/manualCodecs.ts). Their `Serialize` is derived and generated.
MANUAL_CODECS = {
    "PitchSourceState": "untagged: legacy plain options (= enabled) or {enabled, options}",
}

# Types deserialized `from = "Wire"`: the wire type's schema is generated as well, and the
# TS side hand-writes the `From<Wire>` conversion (manualCodecs.ts, FROM_WIRE).
FROM_CONVERSIONS = {
    "ParamBlockEditSet": "schema_version normalized to 2",
    "UserParamBlock": "grouped_from with 2+ children becomes a Group geometry",
}

# Types with a hand-written `impl Default`; the TS defaults live in manualDefaults.ts and are
# pinned against Rust by kernel/tests/ts_port_defaults.rs.
MANUAL_DEFAULTS = {
    "UiSettings",
    "TimelineSnapSettings",
    "SilenceDetectSettings",
    "SearchSettings",
    "RenderCacheSettings",
    "RecordingSettings",
    "PluginMusicalContext",
    "MidiEditorSettings",
    "McpSettings",
    "FolderImportSettings",
    "FileBrowserViewSettings",
    "ExportSettings",
    "ChannelImportPolicy",
    "AutoBackupSettings",
    "MidiPreviewSettings",
    "PitchSourceOptions",
    "ParamBlockEditSet",
    "FlacEncodeOptions",
    "Mp3BitrateMode",
}

# u64 / i64 fields that need all 64 bits (hashes, fingerprints): `bigint` in TS. Every other
# 64-bit integer is a JS `number` (frame counts, milliseconds, sequence numbers).
BIGINT_FIELDS = {
    ("ClipTake", "source_file_fingerprint"),
    ("Clip", "source_file_fingerprint"),
    ("ChannelDecisionRecord", "fingerprint"),
    ("ChannelDecisionRecord", "policy_sig"),
    ("TrackParamsState", "pitch_projection_fingerprint"),
}

# Serde default functions -> TS expression (as source text).
DEFAULT_FNS = {
    "default_base_scale": '"C"',
    "default_beats_per_bar": "4",
    "default_time_signature_denominator": "4",
    "default_grid_size": '"1/4"',
    "default_project_scale_notes": "[0, 2, 4, 5, 7, 9, 11]",
    "default_next_track_order": "1",
    "default_gain": "1",
    "default_playback_rate": "1",
    "default_clip_color": '"emerald"',
    "default_fade_curve": '""',
    "default_frame_period_ms": "5",
    "default_formant_target_f1_hz": "800",
    "default_formant_target_f2_hz": "1400",
    "default_formant_strength": "0.5",
    "default_pitch_source_channels": "0xffff",
    "default_preview_channels": "0xffff",
    "default_preview_enabled": "true",
    "default_preview_gain_db": "-12",
    "default_preview_polyphony": "32",
    "default_pitch_bend_ranges": "Array.from({ length: 16 }, () => 2)",
    "default_true_value": "true",
    "default_mcp_preferred_port": "39393",
    # Settings (stage G).
    "default_vibrato_attack_ms": "90",
    "default_vibrato_baseline": "\"line\"",
    "default_vibrato_curve": "\"exp\"",
    "default_vibrato_cycles": "6",
    "default_vibrato_hundred": "100",
    "default_vibrato_one": "1",
    "default_vibrato_rate_hz": "5.5",
    "default_vibrato_rate_mode": "\"hz\"",
    "default_vibrato_release_ms": "90",
    "default_auto_scroll_mode": "\"scroll\"",
    "default_channel_import_mode": "\"smart\"",
    "default_channel_mask": "0xffff",
    "default_detect_tolerance": "Math.fround(0.01)",
    "default_detect_window_count": "12",
    "default_detect_window_sec": "0.25",
    "default_drag_direction": "\"y-only\"",
    "default_draw_drag_direction": "\"free\"",
    "default_export_bit_depth": "32",
    "default_export_sample_rate": "48000",
    "default_false_value": "false",
    "default_file_browser_density": "\"compact\"",
    "default_file_browser_details_column": "\"size\"",
    "default_file_browser_sort_mode": "\"name\"",
    "default_folder_import_mode": "\"across-tracks\"",
    "default_grid_min_spacing_px": "8",
    "default_hifigan_mel_stretch": "true",
    "default_metronome_gain": "0.5",
    "default_metronome_mode": "\"grid\"",
    "default_metronome_sound": "\"click\"",
    "default_midi_editor_grid": "\"1/16\"",
    "default_midi_editor_velocity": "100",
    "default_midi_import_position": "\"selection\"",
    "default_midi_import_target_param_editor": "\"pitchParam\"",
    "default_midi_import_target_timeline": "\"pitchRef\"",
    "default_midi_note_bpm_mode": "\"midi\"",
    "default_midi_note_color_mode": "\"channel\"",
    "default_midi_note_labels": "\"both\"",
    "default_midi_pitch_snap_scope": "\"root\"",
    "default_midi_ruler_unit": "\"barBeats\"",
    "default_midi_specified_bpm": "120",
    "default_mono_target_mode": "2",
    "default_ort_ep": "\"auto\"",
    "default_pitch_snap_scale": "\"C\"",
    "default_pitch_snap_unit": "\"semitone\"",
    "default_primary_time_unit": "\"barBeats\"",
    "default_reaper_midi_import_pitch_source": "true",
    "default_recording_bit_depth": "24",
    "default_recording_capture_mode": "\"device\"",
    "default_recording_channels": "2",
    "default_recording_gain_db": "0",
    "default_recording_loopback_device": "\"default\"",
    "default_recording_path_template": "\"<ProjectFolder>/HiFiShifter Record/%Y-%m-%d-%H-%M-%S.wav\"",
    "default_recording_sample_rate": "48000",
    "default_recording_source_device": "\"default\"",
    "default_render_cache_location": "\"system\"",
    "default_render_cache_max_age_days": "90",
    "default_render_cache_max_entry_mb": "512",
    "default_render_cache_max_size_mb": "4096",
    "default_render_cache_min_clip_secs": "0",
    "default_render_cache_min_entry_kb": "4",
    "default_render_cache_min_free_disk_mb": "512",
    "default_render_cache_write_mode": "\"manual\"",
    "default_ripple_mode": "\"track\"",
    "default_ruler_label_spacing_px": "110",
    "default_scale_highlight_mode": "\"off\"",
    "default_search_mode": "\"smart\"",
    "default_secondary_time_unit": "\"clock\"",
    "default_silence_action": "\"close\"",
    "default_silence_cut_fade": "5",
    "default_silence_method": "\"rms\"",
    "default_silence_min_silence": "120",
    "default_silence_padding": "10",
    "default_silence_threshold": "-50",
    "default_snap_distance_px": "4",
    "default_split_transition_curve": "\"keep\"",
    "default_split_transition_duration_percent": "1",
    "default_split_transition_duration_sec": "0.01",
    "default_split_transition_duration_unit": "\"seconds\"",
    "default_pitch_midi_export_segmentation_mode": '"auto"',
    "default_split_transition_mode": "\"fade\"",
    "default_split_transition_overlap_crossfade": "\"auto\"",
    "default_timed_backup_interval_sec": "300",
    "default_timed_backup_path_template": "\"<ProjectFolder>/HiFiShifter Backup/<ProjectName>_%Y-%m-%d-%H-%M-%S.hshp\"",
    "default_true": "true",
    "default_unvoiced_pitch_policy": "\"bridge\"",
}

# Serde skip_serializing_if predicates -> name of a TS predicate in serde/runtime.ts.
SKIP_FNS = {
    "Option::is_none": "isNone",
    "Vec::is_empty": "isEmptyArray",
    "String::is_empty": "isEmptyString",
    "BTreeMap::is_empty": "isEmptyMap",
    "HashMap::is_empty": "isEmptyMap",
    "BTreeSet::is_empty": "isEmptySet",
    "HashSet::is_empty": "isEmptySet",
    "is_false": "isFalse",
    "is_default_frame_period": "isDefaultFramePeriod",
    "btree_map_string_track_params_is_empty": "isEmptyMap",
    "hash_set_string_is_empty": "isEmptySet",
    "SynthConfig::is_default": "isDefaultSynthConfig",
    "PitchSourceState::is_default": "isDefaultPitchSourceState",
    "PitchSourceTarget::is_own": "isOwnPitchTarget",
    "crate::param_blocks::ParamBlockEditSet::is_empty": "isEmptyParamBlockEditSet",
    "ParamBlockEditSet::is_empty": "isEmptyParamBlockEditSet",
}

# Serde `with` modules -> TS map behaviour. Both sort keys on write.
WITH_MODULES = {"sorted_curve_map": "sorted", "sorted_f64_map": "sorted"}

PRIMS = {
    "f32": "f32",
    "f64": "f64",
    "u8": "u8",
    "u16": "u16",
    "u32": "u32",
    "u64": "u64",
    "usize": "u64",
    "i8": "i8",
    "i16": "i16",
    "i32": "i32",
    "i64": "i64",
    "isize": "i64",
    "bool": "bool",
    "String": "string",
    "char": "string",
}


# ── Rust source parsing ──────────────────────────────────────────────────────────────────


def strip_comments(text: str) -> str:
    out, i, n = [], 0, len(text)
    while i < n:
        if text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif text.startswith("/*", i):
            depth, i = 1, i + 2
            while i < n and depth:
                if text.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif text.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
        elif text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            out.append(text[i : j + 1])
            i = j + 1
        else:
            out.append(text[i])
            i += 1
    return "".join(out)


def split_top(text: str, sep: str = ",") -> list[str]:
    parts, depth, cur, in_str = [], 0, [], False
    for c in text:
        if c == '"':
            in_str = not in_str
        if not in_str:
            if c in "<([{":
                depth += 1
            elif c in ">)]}":
                depth -= 1
            elif c == sep and depth == 0:
                parts.append("".join(cur))
                cur = []
                continue
        cur.append(c)
    if "".join(cur).strip():
        parts.append("".join(cur))
    return [p.strip() for p in parts if p.strip()]


def take_attrs(text: str) -> tuple[list[str], str]:
    """Leading `#[...]` attributes of `text`, and the rest."""
    attrs = []
    text = text.lstrip()
    while text.startswith("#["):
        depth, i = 0, 1
        while True:
            c = text[i]
            if c == "[":
                depth += 1
            elif c == "]":
                depth -= 1
                if depth == 0:
                    break
            i += 1
        attrs.append(text[2:i].strip())
        text = text[i + 1 :].lstrip()
    return attrs, text


def serde_args(attrs: list[str]) -> list[tuple[str, str | None]]:
    out = []
    for a in attrs:
        m = re.fullmatch(r"serde\s*\((.*)\)", a, re.S)
        if not m:
            continue
        for part in split_top(m.group(1)):
            if "=" in part:
                k, v = part.split("=", 1)
                out.append((k.strip(), v.strip().strip('"')))
            else:
                out.append((part.strip(), None))
    return out


def cfg_disabled(attrs: list[str]) -> bool:
    # Kernel features the app builds with: onnx, vslib, soundtouch. `not(feature = ...)` is off.
    for a in attrs:
        if a.startswith("cfg(") and "not(feature" in a:
            return True
        if a.startswith("cfg(test"):
            return True
    return False


@dataclass
class Field:
    name: str
    ty: str
    attrs: list[str]


@dataclass
class Variant:
    name: str
    shape: str  # unit | newtype | struct
    ty: str | None
    fields: list[Field]
    attrs: list[str]


@dataclass
class Item:
    name: str
    kind: str  # struct | enum
    path: str
    attrs: list[str]
    fields: list[Field] = field(default_factory=list)
    variants: list[Variant] = field(default_factory=list)
    derives: set[str] = field(default_factory=set)
    manual_default: bool = False
    error: str | None = None


def parse_fields(body: str) -> list[Field]:
    fields = []
    for part in split_top(body):
        attrs, rest = take_attrs(part)
        rest = re.sub(r"^pub(\([^)]*\))?\s+", "", rest)
        m = re.fullmatch(r"(\w+)\s*:\s*(.+)", rest, re.S)
        if not m:
            raise SystemExit(f"cannot parse field: {part!r}")
        if cfg_disabled(attrs):
            continue
        fields.append(Field(m.group(1), " ".join(m.group(2).split()), attrs))
    return fields


def parse_items() -> dict[str, list[Item]]:
    items: dict[str, list[Item]] = {}
    for path in sorted(KERNEL_SRC.rglob("*.rs")):
        rel = str(path.relative_to(KERNEL_SRC))
        if "tests" in path.parts or path.name == "tests.rs" or path.name.endswith("_tests.rs"):
            continue
        text = strip_comments(path.read_text(encoding="utf-8"))
        for m in re.finditer(r"(?:pub(?:\([^)]*\))?\s+)?(struct|enum)\s+(\w+)\s*(\{|\(|;)", text):
            kind, name = m.group(1), m.group(2)
            # Attributes directly above the item.
            head = text[: m.start()]
            attrs_rev, j = [], len(head)
            while True:
                k = head.rstrip()
                if not k.endswith("]"):
                    break
                depth, i = 0, len(k) - 1
                while i >= 0:
                    if k[i] == "]":
                        depth += 1
                    elif k[i] == "[":
                        depth -= 1
                        if depth == 0:
                            break
                    i -= 1
                if i < 1 or k[i - 1] != "#":
                    break
                attrs_rev.append(k[i + 1 : -1].strip())
                head = k[: i - 1]
            attrs = list(reversed(attrs_rev))
            derives = set()
            for a in attrs:
                dm = re.fullmatch(r"derive\s*\((.*)\)", a, re.S)
                if dm:
                    derives |= {d.strip().split("::")[-1] for d in dm.group(1).split(",")}
            if m.group(3) != "{":
                body = ""
            else:
                depth, i = 1, m.end()
                while depth:
                    depth += {"{": 1, "}": -1}.get(text[i], 0)
                    i += 1
                body = text[m.end() : i - 1]
            item = Item(name, kind, rel, attrs, derives=derives)
            if re.search(r"impl\s+Default\s+for\s+%s\b" % name, text):
                item.manual_default = True
            try:
                parse_body(item, kind, name, body)
            except SystemExit as err:
                item.error = str(err)
            items.setdefault(name, []).append(item)
    return items


def parse_body(item: "Item", kind: str, name: str, body: str) -> None:
    if True:
            if kind == "struct":
                item.fields = parse_fields(body) if body else []
            else:
                for part in split_top(body):
                    vattrs, rest = take_attrs(part)
                    if cfg_disabled(vattrs):
                        continue
                    vm = re.fullmatch(r"(\w+)\s*(\{(.*)\}|\((.*)\)|=\s*[^,]+)?", rest, re.S)
                    if not vm:
                        raise SystemExit(f"cannot parse variant in {name}: {part!r}")
                    if vm.group(2) is not None and vm.group(2).startswith("="):
                        item.variants.append(Variant(vm.group(1), "unit", None, [], vattrs))
                    elif vm.group(3) is not None:
                        item.variants.append(
                            Variant(vm.group(1), "struct", None, parse_fields(vm.group(3)), vattrs)
                        )
                    elif vm.group(4) is not None:
                        item.variants.append(
                            Variant(vm.group(1), "newtype", " ".join(vm.group(4).split()), [], vattrs)
                        )
                    else:
                        item.variants.append(Variant(vm.group(1), "unit", None, [], vattrs))


# ── Type expressions ─────────────────────────────────────────────────────────────────────


def parse_type(ty: str) -> dict:
    ty = ty.strip()
    ty = re.sub(r"^(crate|super|self|std|serde_json|core)::", "", ty)
    while "::" in ty.split("<")[0]:
        ty = ty.split("::", 1)[1]
    if ty.startswith("(") and ty.endswith(")"):
        return {"t": "tuple", "items": [parse_type(x) for x in split_top(ty[1:-1])]}
    m = re.fullmatch(r"\[\s*(.+)\s*;\s*(\d+)\s*\]", ty)
    if m:
        return {"t": "array", "of": parse_type(m.group(1)), "len": int(m.group(2))}
    m = re.fullmatch(r"(\w+)\s*<(.+)>", ty, re.S)
    if m:
        head, args = m.group(1), split_top(m.group(2))
        if head == "Option":
            return {"t": "option", "of": parse_type(args[0])}
        if head in ("Vec", "VecDeque"):
            return {"t": "vec", "of": parse_type(args[0])}
        if head in ("Box", "Arc", "Rc"):
            return parse_type(args[0])
        if head in ("HashMap", "BTreeMap"):
            return {"t": "map", "of": parse_type(args[1]), "sorted": head == "BTreeMap"}
        if head == "Map" and len(args) == 2 and args[1].split("::")[-1] == "Value":
            # serde_json::Map without `preserve_order`: a BTreeMap of JSON values.
            return {"t": "map", "of": {"t": "json"}, "sorted": True}
        if head in ("HashSet", "BTreeSet"):
            return {"t": "set", "of": parse_type(args[0]), "sorted": head == "BTreeSet"}
        raise SystemExit(f"unsupported generic type {ty}")
    if ty in PRIMS:
        return {"t": "prim", "p": PRIMS[ty]}
    if ty == "Value":
        return {"t": "json"}
    if re.fullmatch(r"[A-Z]\w*", ty):
        return {"t": "ref", "name": ty}
    raise SystemExit(f"unsupported type {ty}")


def refs_of(t: dict) -> list[str]:
    if t["t"] == "ref":
        return [t["name"]]
    if "of" in t:
        return refs_of(t["of"])
    if t["t"] == "tuple":
        return [r for x in t["items"] for r in refs_of(x)]
    return []


# ── Schema building ──────────────────────────────────────────────────────────────────────


def rename(name: str, rule: str | None, is_variant: bool) -> str:
    if rule is None:
        return name
    words = (
        re.findall(r"[A-Z][a-z0-9]*|[a-z0-9]+", name) if is_variant else name.split("_")
    )
    words = [w.lower() for w in words if w]
    if rule == "snake_case":
        return "_".join(words)
    if rule == "camelCase":
        return words[0] + "".join(w.capitalize() for w in words[1:])
    if rule == "PascalCase":
        return "".join(w.capitalize() for w in words)
    if rule == "kebab-case":
        return "-".join(words)
    if rule == "SCREAMING_SNAKE_CASE":
        return "_".join(w.upper() for w in words)
    if rule == "lowercase":
        return "".join(words)
    raise SystemExit(f"unsupported rename_all {rule}")


def field_schema(owner: str, f: Field, rename_all: str | None) -> dict:
    args = serde_args(f.attrs)
    keys = {k for k, _ in args}
    vals = dict(args)
    t = parse_type(f.ty)
    if (owner, f.name) in BIGINT_FIELDS:
        inner = t["of"] if t["t"] == "option" else t
        assert inner == {"t": "prim", "p": "u64"}, (owner, f.name, t)
        inner["p"] = "u64big"
    out: dict = {"name": f.name, "key": vals.get("rename", rename(f.name, rename_all, False)), "ty": t}
    aliases = [v for k, v in args if k == "alias"]
    if aliases:
        out["aliases"] = aliases
    if "skip" in keys:
        out["skip"] = True
    if "skip_serializing" in keys:
        out["skipSer"] = True
    if "skip_deserializing" in keys:
        out["skipDe"] = True
    if "skip_serializing_if" in keys:
        pred = vals["skip_serializing_if"]
        if pred not in SKIP_FNS:
            raise SystemExit(f"{owner}.{f.name}: unknown skip_serializing_if {pred!r}; add it to SKIP_FNS")
        out["skipIf"] = SKIP_FNS[pred]
    if "default" in keys:
        fn = vals.get("default")
        if fn is None:
            out["default"] = {"k": "type"}
        else:
            fn = fn.split("::")[-1]
            if fn not in DEFAULT_FNS:
                raise SystemExit(f"{owner}.{f.name}: unknown default fn {fn!r}; add it to DEFAULT_FNS")
            out["default"] = {"k": "fn", "fn": fn}
    if "flatten" in keys:
        # Only the "keep unknown keys" form: a JSON map that takes every key the other fields
        # don't, written back after them.
        if t != {"t": "map", "of": {"t": "json"}, "sorted": True}:
            raise SystemExit(f"{owner}.{f.name}: flatten is supported only on serde_json::Map")
        out["flatten"] = True
    if "with" in keys:
        mod = vals["with"]
        if mod not in WITH_MODULES:
            raise SystemExit(f"{owner}.{f.name}: unknown with module {mod!r}")
        assert t["t"] == "map", (owner, f.name)
        t["sorted"] = True
    for k in keys - {
        "rename",
        "alias",
        "skip",
        "skip_serializing",
        "skip_deserializing",
        "skip_serializing_if",
        "default",
        "with",
        "flatten",
    }:
        raise SystemExit(f"{owner}.{f.name}: unsupported serde field attribute {k!r}")
    return out


def build(items: dict[str, list[Item]]) -> dict[str, dict]:
    schema: dict[str, dict] = {}
    queue = list(ROOTS)
    while queue:
        name = queue.pop(0)
        if name in schema:
            continue
        defs = items.get(name)
        if not defs:
            raise SystemExit(f"type {name} not found in the kernel sources")
        serde_defs = [d for d in defs if {"Serialize", "Deserialize"} & d.derives or name in MANUAL_CODECS]
        if len(serde_defs) != 1:
            raise SystemExit(f"type {name}: {len(serde_defs)} serde definitions ({[d.path for d in defs]})")
        item = serde_defs[0]
        if item.error:
            raise SystemExit(f"type {name}: {item.error}")
        cargs = serde_args(item.attrs)
        ckeys = {k for k, _ in cargs}
        cvals = dict(cargs)
        entry: dict = {"kind": item.kind, "rust": item.path}
        if name in MANUAL_CODECS:
            entry["manual"] = MANUAL_CODECS[name]
        elif ckeys & {"untagged", "try_from", "into", "transparent", "flatten", "content"}:
            raise SystemExit(f"type {name}: container attributes {ckeys} need a manual codec")
        if "from" in ckeys:
            if name not in FROM_CONVERSIONS:
                raise SystemExit(f"type {name} deserializes from {cvals['from']}; add it to FROM_CONVERSIONS")
            entry["decodeFrom"] = cvals["from"]
            queue.append(cvals["from"])
        if "deny_unknown_fields" in ckeys:
            entry["denyUnknown"] = True
        if "default" in ckeys:
            entry["containerDefault"] = True
        if item.manual_default:
            entry["manualDefault"] = True
        elif "Default" in item.derives:
            entry["derivedDefault"] = True
        rename_all = cvals.get("rename_all")
        if item.kind == "struct":
            entry["fields"] = [field_schema(name, f, rename_all) for f in item.fields]
            for f in entry["fields"]:
                queue += refs_of(f["ty"])
        else:
            if "tag" in ckeys:
                entry["tag"] = cvals["tag"]
            variants = []
            for v in item.variants:
                vargs = dict(serde_args(v.attrs))
                ve: dict = {"name": v.name, "key": vargs.get("rename", rename(v.name, rename_all, True)), "shape": v.shape}
                if "other" in vargs:
                    ve["other"] = True
                if "default" in v.attrs:
                    ve["isDefault"] = True
                aliases = [val for k, val in serde_args(v.attrs) if k == "alias"]
                if aliases:
                    ve["aliases"] = aliases
                if v.shape == "newtype":
                    ve["ty"] = parse_type(v.ty)
                    queue += refs_of(ve["ty"])
                if v.shape == "struct":
                    # Variant fields follow the container's rename_all only via `rename_all_fields`;
                    # plain `rename_all` renames variants, not their fields.
                    ve["fields"] = [field_schema(f"{name}::{v.name}", f, cvals.get("rename_all_fields")) for f in v.fields]
                    for f in ve["fields"]:
                        queue += refs_of(f["ty"])
                variants.append(ve)
            entry["variants"] = variants
        schema[name] = entry
    # A hand-written Default matters only where serde falls back to it.
    needed = {n for n, e in schema.items() if e.get("containerDefault")}
    for e in schema.values():
        for f in e.get("fields", []) + [vf for v in e.get("variants", []) for vf in v.get("fields", [])]:
            if f.get("default", {}).get("k") == "type" and f["ty"]["t"] == "ref":
                needed.add(f["ty"]["name"])
    # A derived Default defaults each field with its type's Default: follow that through
    # (options and collections default to empty, so only direct refs, arrays and tuples).
    def direct_refs(t: dict) -> list[str]:
        if t["t"] == "ref":
            return [t["name"]]
        if t["t"] == "array":
            return direct_refs(t["of"])
        if t["t"] == "tuple":
            return [r for x in t["items"] for r in direct_refs(x)]
        return []

    queue2 = sorted(needed)
    while queue2:
        n = queue2.pop()
        e = schema[n]
        if e.get("derivedDefault") and e["kind"] == "struct":
            for f in e["fields"]:
                for r in direct_refs(f["ty"]):
                    if r not in needed:
                        needed.add(r)
                        queue2.append(r)
    for n in sorted(needed):
        if schema[n].get("manualDefault") and n not in MANUAL_DEFAULTS:
            raise SystemExit(f"type {n} has a hand-written Default that serde uses; add it to MANUAL_DEFAULTS")
    for n in MANUAL_DEFAULTS - needed:
        raise SystemExit(f"MANUAL_DEFAULTS lists {n}, which serde never defaults; remove it")
    return schema


# ── TypeScript output ────────────────────────────────────────────────────────────────────


def ts_type(t: dict) -> str:
    k = t["t"]
    if k == "prim":
        return {"bool": "boolean", "string": "string", "u64big": "bigint"}.get(t["p"], "number")
    if k == "option":
        return f"{ts_type(t['of'])} | null"
    if k in ("vec", "array"):
        inner = ts_type(t["of"])
        return f"Array<{inner}>"
    if k == "map":
        return f"Record<string, {ts_type(t['of'])}>"
    if k == "set":
        return f"Set<{ts_type(t['of'])}>"
    if k == "json":
        return "unknown"
    if k == "tuple":
        return "[" + ", ".join(ts_type(x) for x in t["items"]) + "]"
    if k == "ref":
        return t["name"]
    raise AssertionError(t)


def render(schema: dict[str, dict]) -> tuple[str, str]:
    lines = [
        "// GENERATED by scripts/ts-port/gen_kernel_schema.py from backend/hifishifter-kernel/src.",
        "// Do not edit by hand: change the Rust type (or the script's tables) and regenerate.",
        "// `--check` fails when this file is stale.",
        "",
        'import type { SchemaTable } from "./schemaTypes.ts";',
        "",
        'export type * from "./kernelTypes.gen.ts";',
        "",
        "/** Serde default functions of the kernel, by name. */",
        "export const DEFAULT_FNS = {",
    ]
    used_fns = sorted(
        {
            f["default"]["fn"]
            for e in schema.values()
            for f in e.get("fields", []) + [vf for v in e.get("variants", []) for vf in v.get("fields", [])]
            if f.get("default", {}).get("k") == "fn"
        }
    )
    for fn in used_fns:
        lines.append(f"    {fn}: (): unknown => {DEFAULT_FNS[fn]},")
    lines += ["} as const;", "", "/** Serde shape of every kernel type the TS backend reads or writes. */"]
    lines.append("export const KERNEL_SCHEMA: SchemaTable = {")
    for name, e in schema.items():
        head = {k: v for k, v in e.items() if k not in ("fields", "variants")}
        lines.append(f"    {name}: {{")
        for k, v in head.items():
            lines.append(f"        {k}: {json.dumps(v)},")
        if "fields" in e:
            lines.append("        fields: [")
            for f in e["fields"]:
                lines.append(f"            {json.dumps(f)},")
            lines.append("        ],")
        if "variants" in e:
            lines.append("        variants: [")
            for v in e["variants"]:
                lines.append(f"            {json.dumps(v)},")
            lines.append("        ],")
        lines.append("    },")
    lines.append("};")
    lines.append("")
    schema_text = "\n".join(lines)
    lines = [
        "// GENERATED by scripts/ts-port/gen_kernel_schema.py from backend/hifishifter-kernel/src.",
        "// Do not edit by hand: change the Rust type (or the script's tables) and regenerate.",
        "// `--check` fails when this file is stale.",
        "",
        "// Interfaces of the kernel types, keyed by Rust field names (wire names: kernelSchema.gen.ts).",
        "",
    ]
    for name, e in schema.items():
        lines.append(f"/** `{e['rust']}` */")
        if e["kind"] == "struct":
            lines.append(f"export interface {name} {{")
            for f in e["fields"]:
                lines.append(f"    {f['name']}: {ts_type(f['ty'])};")
            lines.append("}")
        else:
            alts = []
            for v in e["variants"]:
                if v["shape"] == "unit":
                    alts.append(json.dumps(v["name"]))
                elif v["shape"] == "newtype":
                    alts.append(f'{{ variant: "{v["name"]}"; value: {ts_type(v["ty"])} }}')
                else:
                    fs = "; ".join(f"{f['name']}: {ts_type(f['ty'])}" for f in v["fields"])
                    alts.append(f'{{ variant: "{v["name"]}"; {fs} }}')
            lines.append(f"export type {name} =")
            for i, a in enumerate(alts):
                lines.append(f"    | {a}" + (";" if i == len(alts) - 1 else ""))
        lines.append("")
    return schema_text, "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="fail if the generated file is stale")
    args = ap.parse_args()
    outputs = dict(zip((OUT, OUT_TYPES), render(build(parse_items()))))
    if args.check:
        stale = [p for p, text in outputs.items() if (p.read_text(encoding="utf-8") if p.exists() else "") != text]
        for p in stale:
            print(f"{p.relative_to(REPO)} is stale; run scripts/ts-port/gen_kernel_schema.py", file=sys.stderr)
        if stale:
            return 1
        print("kernel schema up to date")
        return 0
    for p, text in outputs.items():
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
        print(f"wrote {p.relative_to(REPO)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
