//! The REAPER RPP parser and REAPERMedia writer, replayed by the TypeScript port (stage E1).
//!
//! A set of inputs (synthetic edge cases and a real REAPER 7.81 project) goes through
//! `parse_clipboard_bytes`; the fixture records the parsed model, the take and fade helpers,
//! the stretch-marker segments, `serialize_reaper_clipboard` in both modes and the parse of
//! what it wrote. The TS test (`frontend/src/tsBackend/kernel/interchange/reaper/parser.parity.test.ts`)
//! parses the same inputs and must produce the same values and bytes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_reaper_parser`.

mod ts_port_support;

use hifishifter_kernel::interchange::reaper::parser::{
    item_time_to_take_env_u, parse_clipboard_bytes, reaper_fade_auto_length_sec,
    reaper_fade_effective_length_sec, reaper_fade_is_auto, reaper_fade_manual_length_sec,
    reaper_fade_shape_dir, serialize_reaper_clipboard, stretch_segments_full_cover, ReaperData,
    ReaperEnvelope, ReaperItem, ReaperSource, ReaperTake, ReaperTrack,
};
use serde_json::{json, Value};
use ts_port_support::{check_fixture, fixtures_dir};

const PROJECT: &str = "<REAPER_PROJECT 0.1 \"7.0/win64\" 1700000000\r
  TEMPO 120 3 8 0\r
  <TEMPOENVEX\r
    EGUID {00000000-0000-0000-0000-000000000000}\r
    ACT 1 -1\r
    PT 0 120 1 262148\r
    PT 4.5 90 0 524294 0 0\r
    PT -2 100 1\r
    PT 9 140 1 7\r
    PT 10 60\r
  >\r
  <TRACK {AAAA}\r
    NAME \"Lead vocal\"\r
    VOLPAN 0.5 -0.25 -1 -1 1\r
    MUTESOLO 1 0 0\r
    IPHASE 1\r
    ISBUS 1 1\r
    <VOLENV2\r
      ACT 1 -1\r
      DEFSHAPE 0 -1 -1\r
      PT 0 1 0\r
      PT 2.5 0.5 0 0 1\r
    >\r
    <ITEM\r
      POSITION 1.5 3\r
      SNAPOFFS 0.0001220703125\r
      LENGTH 4 8\r
      LOOP 0\r
      ALLTAKES 1\r
      FADEIN 1 0.01 0 1 0 0.5 0\r
      FADEOUT 2 0.2 0.35 2 1 -0.5 0.25\r
      MUTE 1 0\r
      SEL 1\r
      GROUP 3\r
      SM 0 0 + 1 1.5 0.2 + 3 3.5\r
      NAME \"take one.wav\"\r
      VOLPAN 0.8 0.1 1 -1\r
      SOFFS 0.5\r
      PLAYRATE 1.25 1 -2 -1 0 0.0025\r
      CHANMODE 3\r
      <SOURCE WAVE\r
        FILE \"Audio/take one.wav\" 1\r
      >\r
      <PITCHENV\r
        ACT 1 -1\r
        DEFSHAPE 0 6 -1\r
        PT 0 1 0\r
        PT 2 -1.5 0\r
      >\r
      TAKE SEL\r
      NAME Alt take\r
      TAKEVOLPAN 0.5 0 1 -1\r
      SOFFS 1.25\r
      PLAYRATE 0.5 1 0 -1 0 0.0025\r
      CHANMODE 0\r
      <SOURCE SECTION\r
        LENGTH 3\r
        MODE 3\r
        STARTPOS 0.75\r
        OVERLAP 0.01\r
        <SOURCE WAVE\r
          FILE \"C:\\Media\\alt.wav\"\r
          STARTPOS 9\r
          LENGTH 9\r
        >\r
      >\r
      <VOLENV\r
        ACT 0 -1\r
        PT 0 0.75 0\r
      >\r
      TAKE\r
      NAME Third\r
      <SOURCE WAVE\r
        FILE third.wav\r
      >\r
    >\r
    <ITEM\r
      POSITION 8\r
      LENGTH 2\r
      FADEIN 1 0 0\r
      <TAKE SEL\r
        NAME \"block take\"\r
        VOLPAN 0.9 0 1 -1\r
        FADEIN 1 0.05 0 1 0 0 0\r
        SOFFS 0.1\r
        PLAYRATE 2 1 0 -1 0 0.0025\r
        CHANMODE 4\r
        <SOURCE MIDI\r
          HASDATA 1 480 QN\r
          CCINTERP 32\r
          IGNTEMPO 1 96.5 7 8\r
          E 0 90 3c 64\r
          e 240 80 3C 00\r
          E 10 b0 07\r
          X 0 480 90 40 7f\r
          E 5 zz 1G 100\r
          E 3 +f -1 ff\r
        >\r
        <PANENV\r
          PT 0 0 0\r
        >\r
      >\r
      <TAKE\r
        NAME other\r
        SEL 1\r
        <SOURCE MIDI\r
          HASDATA 1 960 QN\r
        >\r
      >\r
    >\r
  >\r
  <TRACK\r
    NAME bus\r
    ISBUS 2 -1\r
    <ITEM\r
      POSITION 0\r
      LENGTH 1\r
      LOOP 1\r
      SM 0.5 0.4\r
      TAKE\r
      NAME \"line take\"\r
      <SOURCE WAVE\r
        FILE \"x.wav\"\r
      >\r
    >\r
  >\r
>\r
";

const CLIPBOARD: &[&str] = &[
    "<ITEM",
    "POSITION 2.000000000000",
    "LENGTH 1.5",
    "LOOP 1",
    "SM 0.0005 0.3 + 1 1.2 -0.1",
    "NAME clip",
    "<SOURCE WAVE",
    "FILE \"/home/u/a.wav\"",
    ">",
    ">",
    "<ENVSEG VOLENV2",
    "SEG_RANGE 2 3.5 4 7",
    "PT 2 1 0 0 0 0 0 4",
    ">",
    "TRACKSKIP 2 1",
    "<ITEM",
    "POSITION 0.5",
    "LENGTH 0.25",
    "<SOURCE WAVE",
    "FILE b.wav",
    ">",
    ">",
    "TRACKSKIP 1 1",
    "<VOLENV",
    "PT 0 1",
    ">",
];

const NESTED: &str = "<OUTER\n  TEMPO 99 4 4\n  <INNER\n    TEMPO 140 5 4\n    <TRACK\n      NAME deep\n    >\n  >\n>\n";

const NUMBERS: &str = "<TRACK\n\
NAME\n\
VOLPAN +5 -0 1e5 .5 5. +.5e-3 1_0 0x10 inf NaN 1e400 -\n\
MUTESOLO +2 -3 4.0 2147483648 x\n\
IPHASE 0.0\n\
ISBUS\n\
<ITEM\n\
POSITION -0\n\
LENGTH\n\
LOOP 2\n\
FADEIN 1\n\
FADEOUT\n\
SM 1 + 2 + + 3 4 5 6 +\n\
GROUP -4\n\
>\n\
>\n\
<ITEM\n\
POSITION 4\n\
>\n";

const UNCLOSED: &str =
    ">\n>\n<TRACK\n  NAME \"half quoted\n  <ITEM\n    POSITION 3\n    <SOURCE WAV\n      FILE\n";

/// Each case: name and raw bytes.
fn cases() -> Vec<(String, Vec<u8>)> {
    let mut lossy = b"<TRACK\n  NAME caf\xe9 \xff\xfe\n  <ITEM\n    NAME \"\xe4\xb8\xad\xe6\x96\x87 \xe4\xb8\"\n    <SOURCE WAVE\n      FILE \"C:/\xc3\x28.wav\"\n    >\n  >\n>\n".to_vec();
    lossy.extend_from_slice(b"\r\r\n\x0b\x0c \xc2\x85TRACKSKIP 1 1\n");
    let mut clip = Vec::new();
    for line in CLIPBOARD {
        clip.extend_from_slice(line.as_bytes());
        clip.push(0);
    }
    let real = std::fs::read(
        fixtures_dir().join("../../../hifishifter-plugin/tests/fixtures/gui-keyboard-edited.RPP"),
    )
    .unwrap();
    vec![
        ("project".into(), PROJECT.as_bytes().to_vec()),
        ("clipboard".into(), clip),
        ("nested".into(), NESTED.as_bytes().to_vec()),
        ("numbers".into(), NUMBERS.as_bytes().to_vec()),
        ("unclosed".into(), UNCLOSED.as_bytes().to_vec()),
        ("lossy".into(), lossy),
        ("empty".into(), b" \r\n\x00\t\n".to_vec()),
        // A BOM is not whitespace to Rust: the first line is no block opener.
        (
            "bom".into(),
            b"\xef\xbb\xbf<TRACK\n<ITEM\nPOSITION 1\n>\n>\n<ITEM\nPOSITION 2\n>\n".to_vec(),
        ),
        ("gui-keyboard-edited.RPP".into(), real),
    ]
}

fn source_value(src: &ReaperSource) -> Value {
    json!({
        "source_type": src.source_type,
        "file_path": src.file_path,
        "resolved_path": src.resolved_path(),
        "section_mode": src.section_mode,
        "section_start_sec": src.section_start_sec,
        "section_length_sec": src.section_length_sec,
        "midi_source": src.midi_source.as_ref().map(|m| json!({
            "ticks_per_qn": m.ticks_per_qn,
            "events": m.events.iter()
                .map(|e| json!([e.tick_offset, e.status, e.data1, e.data2]))
                .collect::<Vec<_>>(),
            "igntempo": m.igntempo.as_ref().map(|t| json!({
                "ignore_project": t.ignore_project,
                "tempo": t.tempo,
                "beats": t.beats,
                "beat_note": t.beat_note,
            })),
        })),
    })
}

fn envelope_value(env: &ReaperEnvelope) -> Value {
    json!({
        "env_type": env.env_type,
        "act": env.act,
        "seg_range": env.seg_range,
        "points": env.points,
        "def_shape": env.def_shape,
    })
}

fn fade_value(values: &[f64]) -> Value {
    let (shape, dir) = reaper_fade_shape_dir(values);
    json!({
        "values": values,
        "is_auto": reaper_fade_is_auto(values),
        "manual": reaper_fade_manual_length_sec(values),
        "auto": reaper_fade_auto_length_sec(values),
        "effective": reaper_fade_effective_length_sec(values),
        "shape": shape,
        "dir": dir,
    })
}

fn take_value(take: &ReaperTake) -> Value {
    json!({
        "selected": take.selected,
        "name": take.name,
        "vol_pan": take.vol_pan,
        "fade_in": fade_value(&take.fade_in),
        "fade_out": fade_value(&take.fade_out),
        "s_offs": take.s_offs,
        "play_rate": take.play_rate,
        "chan_mode": take.chan_mode,
        "source": take.source.as_ref().map(source_value),
        "envelopes": take.envelopes.iter().map(envelope_value).collect::<Vec<_>>(),
    })
}

fn active_take_index(item: &ReaperItem) -> Value {
    let active = item.active_take();
    if std::ptr::eq(active, &item.default_take) {
        return json!("default");
    }
    let index = item.takes.iter().position(|t| std::ptr::eq(t, active));
    json!(index)
}

fn segments(item: &ReaperItem, reversed: bool) -> Value {
    let take = item.active_take();
    let rate = take.play_rate.first().copied().unwrap_or(1.0);
    let segs = stretch_segments_full_cover(
        &item.stretch_markers,
        take.s_offs,
        rate,
        item.length,
        Some(20.0),
        reversed,
    );
    json!(segs
        .iter()
        .map(|s| json!([
            s.offset_start,
            s.offset_end,
            s.src_start,
            s.src_end,
            s.velocity_start,
            s.velocity_end,
            s.offset_length(),
            s.velocity_average(),
        ]))
        .collect::<Vec<_>>())
}

fn item_value(item: &ReaperItem) -> Value {
    let rate = item.active_take().play_rate.first().copied().unwrap_or(1.0);
    let env_u = [0.0, 1.0, 2.5].map(|t| item_time_to_take_env_u(t, rate));
    json!({
        "position": item.position,
        "snap_offs": item.snap_offs,
        "length": item.length,
        "is_loop": item.is_loop,
        "has_loop_token": item.has_loop_token,
        "all_takes": item.all_takes,
        "fade_in": fade_value(&item.fade_in),
        "fade_out": fade_value(&item.fade_out),
        "mute": item.mute,
        "selected": item.selected,
        "takes": item.takes.iter().map(take_value).collect::<Vec<_>>(),
        "default_take": take_value(&item.default_take),
        "stretch_markers": item.stretch_markers.iter()
            .map(|m| json!([m.offset, m.position, m.velocity_change]))
            .collect::<Vec<_>>(),
        "group_id": item.group_id,
        "position_qn": item.position_qn,
        "length_qn": item.length_qn,
        "active_take": active_take_index(item),
        "active_take_envelopes": item.active_take_envelopes().len(),
        "segments": segments(item, false),
        "segments_reversed": segments(item, true),
        "env_u": env_u,
    })
}

fn track_value(track: &ReaperTrack) -> Value {
    json!({
        "name": track.name,
        "vol_pan": track.vol_pan,
        "mute_solo": track.mute_solo,
        "iphase": track.iphase,
        "isbus": track.isbus,
        "items": track.items.iter().map(item_value).collect::<Vec<_>>(),
        "envelopes": track.envelopes.iter().map(envelope_value).collect::<Vec<_>>(),
    })
}

fn data_value(data: &ReaperData) -> Value {
    json!({
        "tracks": data.tracks.iter().map(track_value).collect::<Vec<_>>(),
        "is_track_data": data.is_track_data,
        "tempo_envelope": data.tempo_envelope.as_ref().map(|env| env.points.iter()
            .map(|p| json!([p.position_sec, p.bpm, p.shape, p.numerator, p.denominator]))
            .collect::<Vec<_>>()),
        "tempo": data.tempo.as_ref().map(|t| json!([t.bpm, t.beats_per_bar, t.beat_note])),
        "track_offsets": data.track_offsets,
    })
}

/// REAPERMedia bytes as text: NUL separators become `\n`, other bytes are lossy UTF-8.
fn media_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('\0', "\n")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn reaper_parser_matches_the_ts_port_fixture() {
    let mut out = Vec::new();
    for (name, bytes) in cases() {
        let input = if name.ends_with(".RPP") {
            json!({ "file": "hifishifter-plugin/tests/fixtures/gui-keyboard-edited.RPP" })
        } else {
            json!({ "hex": hex(&bytes) })
        };
        let parsed = match parse_clipboard_bytes(&bytes) {
            Ok(data) => {
                let as_items = serialize_reaper_clipboard(&data, false);
                let as_tracks = serialize_reaper_clipboard(&data, true);
                let reparsed = parse_clipboard_bytes(&as_items).map(|d| data_value(&d));
                json!({
                    "data": data_value(&data),
                    "items_text": media_text(&as_items),
                    "items_blake3": blake3::hash(&as_items).to_hex().to_string(),
                    "tracks_text": media_text(&as_tracks),
                    "tracks_blake3": blake3::hash(&as_tracks).to_hex().to_string(),
                    "reparsed": reparsed.unwrap_or_else(|e| json!({ "error": e })),
                })
            }
            Err(e) => json!({ "error": e }),
        };
        out.push(json!({ "name": name, "input": input, "parsed": parsed }));
    }
    check_fixture("reaper-parser.json", &json!({ "cases": out }));
}
