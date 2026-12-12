//! The versioned, host-independent state and preset documents.
//!
//! One canonical UTF-8 JSON document is the CLAP state, both VST3 state
//! streams and (with a name) a `.mandelbrotpreset` file:
//!
//! ```json
//! {
//!   "format": "mandelbrot-state",
//!   "version": 1,
//!   "plugin": "com.leo-aa88.mandelbrot",
//!   "params": { "depth": 3.0, "ratio": 2.0, … all 18 keys, plain units … }
//! }
//! ```
//!
//! It holds the patch and nothing else: no notes, phases, LFO positions,
//! controller values or editor geometry.
//!
//! Version 1 is strict. A document is accepted only if it is at most 64 KiB
//! of valid JSON with exactly the expected keys (no unknown, missing or
//! duplicate key at any level), the right `format`, `plugin` and `version`,
//! and all eighteen parameters present as finite numbers inside their
//! ranges. Nothing is clamped or defaulted. Loading is transactional: the
//! whole document is validated into a new value before anything is applied,
//! so a rejected document changes nothing.

use crate::params::{ParamId, ParamValues, DESCRIPTORS, PARAM_COUNT};
use crate::CLAP_ID;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::fmt;
use std::fmt::Write as _;

/// `format` of a state document.
pub const STATE_FORMAT: &str = "mandelbrot-state";
/// `format` of a preset document.
pub const PRESET_FORMAT: &str = "mandelbrot-preset";
/// Current and only schema version.
pub const STATE_VERSION: u64 = 1;
/// Largest accepted document in bytes (64 KiB).
pub const MAX_STATE_BYTES: usize = 64 * 1024;
/// Preset file extension, without the dot.
pub const PRESET_EXTENSION: &str = "mandelbrotpreset";
/// Longest accepted preset name in UTF-8 bytes.
pub const MAX_NAME_BYTES: usize = 128;

/// Why a document was rejected.
#[derive(Clone, Debug, PartialEq)]
pub enum StateError {
    /// Larger than [`MAX_STATE_BYTES`].
    TooLarge(usize),
    /// Not valid UTF-8 JSON: truncated, malformed, a duplicate key, or a non-finite number.
    Malformed(String),
    /// `format` is missing or names another document type.
    WrongFormat,
    /// `plugin` is missing or names another plugin.
    WrongPlugin,
    /// `version` is missing, not an integer, or not supported by this build.
    UnsupportedVersion,
    /// A required key is absent.
    MissingKey(String),
    /// A key this version does not define.
    UnknownKey(String),
    /// A value of the wrong type, not finite, or outside its range.
    BadValue(String),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateError::TooLarge(n) => write!(f, "document is {n} bytes; the limit is {MAX_STATE_BYTES}"),
            StateError::Malformed(e) => write!(f, "not a valid document: {e}"),
            StateError::WrongFormat => write!(f, "not a Mandelbrot document of the expected type"),
            StateError::WrongPlugin => write!(f, "document belongs to a different plugin"),
            StateError::UnsupportedVersion => write!(f, "unsupported document version (this build reads version {STATE_VERSION})"),
            StateError::MissingKey(k) => write!(f, "`{k}` is missing"),
            StateError::UnknownKey(k) => write!(f, "`{k}` is not part of version {STATE_VERSION}"),
            StateError::BadValue(k) => write!(f, "`{k}` has the wrong type or is out of range"),
        }
    }
}

impl std::error::Error for StateError {}

/// A JSON value that refuses duplicate object keys while it is parsed, so
/// a document cannot mean two things depending on which duplicate wins.
#[derive(Clone, Debug, PartialEq)]
enum J {
    Null,
    Bool(bool),
    /// A number written as an integer token.
    Int(f64),
    /// Any other finite number.
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

struct JVisitor;

impl<'de> Visitor<'de> for JVisitor {
    type Value = J;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E>(self, v: bool) -> Result<J, E> {
        Ok(J::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<J, E> {
        Ok(J::Int(v as f64))
    }
    fn visit_u64<E>(self, v: u64) -> Result<J, E> {
        Ok(J::Int(v as f64))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<J, E> {
        if v.is_finite() {
            Ok(J::Num(v))
        } else {
            Err(E::custom("non-finite number"))
        }
    }
    fn visit_str<E>(self, v: &str) -> Result<J, E> {
        Ok(J::Str(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<J, E> {
        Ok(J::Str(v))
    }
    fn visit_unit<E>(self) -> Result<J, E> {
        Ok(J::Null)
    }
    fn visit_none<E>(self) -> Result<J, E> {
        Ok(J::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<J, A::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element::<J>()? {
            out.push(v);
        }
        Ok(J::Arr(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<J, A::Error> {
        let mut out: Vec<(String, J)> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!("duplicate key `{key}`")));
            }
            let value = map.next_value::<J>()?;
            out.push((key, value));
        }
        Ok(J::Obj(out))
    }
}

impl<'de> Deserialize<'de> for J {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<J, D::Error> {
        d.deserialize_any(JVisitor)
    }
}

fn parse(bytes: &[u8]) -> Result<J, StateError> {
    if bytes.len() > MAX_STATE_BYTES {
        return Err(StateError::TooLarge(bytes.len()));
    }
    let j: J = serde_json::from_slice(bytes).map_err(|e| StateError::Malformed(e.to_string()))?;
    match j {
        J::Obj(_) => Ok(j),
        _ => Err(StateError::Malformed("top level is not an object".into())),
    }
}

/// Checks `format`, `plugin` and `version`, then that the document has
/// exactly the keys in `allowed`.
fn check_envelope(doc: &J, format: &str, allowed: &[&str]) -> Result<(), StateError> {
    match doc.get("format") {
        Some(J::Str(f)) if f == format => {}
        _ => return Err(StateError::WrongFormat),
    }
    match doc.get("plugin") {
        Some(J::Str(p)) if p == CLAP_ID => {}
        _ => return Err(StateError::WrongPlugin),
    }
    match doc.get("version") {
        // An integer token only: `1.0` or `1e0` is not a version.
        Some(J::Int(v)) if *v == STATE_VERSION as f64 => {}
        _ => return Err(StateError::UnsupportedVersion),
    }
    let J::Obj(entries) = doc else { return Err(StateError::Malformed("not an object".into())) };
    for (key, _) in entries {
        if !allowed.contains(&key.as_str()) {
            return Err(StateError::UnknownKey(key.clone()));
        }
    }
    for key in allowed {
        if doc.get(key).is_none() {
            return Err(StateError::MissingKey((*key).to_owned()));
        }
    }
    Ok(())
}

/// Reads the `params` object: exactly the eighteen keys, each a finite
/// number inside its range.
fn params_from(doc: &J) -> Result<ParamValues, StateError> {
    let J::Obj(entries) = doc.get("params").ok_or_else(|| StateError::MissingKey("params".into()))? else {
        return Err(StateError::BadValue("params".into()));
    };
    let mut values = [f64::NAN; PARAM_COUNT];
    for (key, value) in entries {
        let id = ParamId::from_key(key).ok_or_else(|| StateError::UnknownKey(format!("params.{key}")))?;
        match value {
            J::Num(n) | J::Int(n) if id.desc().is_valid_plain(*n) => values[id.index()] = crate::params::flush_tiny(*n),
            _ => return Err(StateError::BadValue(format!("params.{key}"))),
        }
    }
    for d in DESCRIPTORS.iter() {
        if values[d.id.index()].is_nan() {
            return Err(StateError::MissingKey(format!("params.{}", d.key)));
        }
    }
    Ok(ParamValues(values))
}

/// Shortest text that parses back to exactly `v` (finite values only).
fn number(v: f64) -> String {
    serde_json::to_string(&v).unwrap_or_else(|_| "0.0".into())
}

fn write_params(out: &mut String, values: &ParamValues) {
    out.push_str("  \"params\": {\n");
    for (i, d) in DESCRIPTORS.iter().enumerate() {
        let comma = if i + 1 < PARAM_COUNT { "," } else { "" };
        let _ = writeln!(out, "    \"{}\": {}{comma}", d.key, number(values.get(d.id)));
    }
    out.push_str("  }\n");
}

/// Everything a plugin instance persists: the patch.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct PluginState {
    pub params: ParamValues,
}

impl PluginState {
    pub fn new(params: ParamValues) -> PluginState {
        PluginState { params }
    }

    /// The canonical document: fixed key order, parameters in schema order,
    /// shortest exact number text, `\n` line ends. Serializing a parsed
    /// document reproduces these bytes. Allocates; not for the audio thread.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut s = String::with_capacity(1024);
        s.push_str("{\n");
        let _ = writeln!(s, "  \"format\": \"{STATE_FORMAT}\",");
        let _ = writeln!(s, "  \"version\": {STATE_VERSION},");
        let _ = writeln!(s, "  \"plugin\": \"{CLAP_ID}\",");
        write_params(&mut s, &self.params);
        s.push_str("}\n");
        s.into_bytes()
    }

    /// Parses and validates a state document. On any error nothing is
    /// returned, so the caller's patch stays as it was.
    pub fn from_bytes(bytes: &[u8]) -> Result<PluginState, StateError> {
        let doc = parse(bytes)?;
        check_envelope(&doc, STATE_FORMAT, &["format", "version", "plugin", "params"])?;
        Ok(PluginState { params: params_from(&doc)? })
    }
}

/// Why a preset name is not acceptable.
pub fn validate_name(name: &str) -> Result<(), StateError> {
    let bad = || StateError::BadValue("name".into());
    if name.trim().is_empty() || name.len() > MAX_NAME_BYTES || name != name.trim() || name.chars().any(|c| c.is_control()) {
        return Err(bad());
    }
    Ok(())
}

/// A named patch.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    /// Display name: 1…128 bytes of UTF-8, no control characters, no
    /// leading or trailing whitespace.
    pub name: String,
    pub params: ParamValues,
}

impl Preset {
    /// The canonical `.mandelbrotpreset` document.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut s = String::with_capacity(1024);
        s.push_str("{\n");
        let _ = writeln!(s, "  \"format\": \"{PRESET_FORMAT}\",");
        let _ = writeln!(s, "  \"version\": {STATE_VERSION},");
        let _ = writeln!(s, "  \"plugin\": \"{CLAP_ID}\",");
        let _ = writeln!(s, "  \"name\": {},", serde_json::to_string(&self.name).unwrap_or_else(|_| "\"\"".into()));
        write_params(&mut s, &self.params);
        s.push_str("}\n");
        s.into_bytes()
    }

    /// Parses and validates a preset document (transactional).
    pub fn from_bytes(bytes: &[u8]) -> Result<Preset, StateError> {
        let doc = parse(bytes)?;
        check_envelope(&doc, PRESET_FORMAT, &["format", "version", "plugin", "name", "params"])?;
        let name = match doc.get("name") {
            Some(J::Str(s)) => s.clone(),
            _ => return Err(StateError::BadValue("name".into())),
        };
        validate_name(&name)?;
        Ok(Preset { name, params: params_from(&doc)? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PluginState {
        let mut p = ParamValues::default();
        for (i, d) in DESCRIPTORS.iter().enumerate() {
            // Awkward values on purpose: thirds and irrationals must survive exactly.
            p.0[i] = d.to_plain(((i as f64 + 1.0) / 3.0).fract() * 0.987_654_321 + 0.001);
        }
        p.0[ParamId::Ratio.index()] = crate::presets::PHI;
        PluginState { params: p }
    }

    fn doc_with(params: &str) -> Vec<u8> {
        format!(r#"{{"format":"{STATE_FORMAT}","version":1,"plugin":"{CLAP_ID}","params":{params}}}"#).into_bytes()
    }

    fn default_params_json() -> String {
        let body: Vec<String> = DESCRIPTORS.iter().map(|d| format!("\"{}\":{}", d.key, number(d.default))).collect();
        format!("{{{}}}", body.join(","))
    }

    #[test]
    fn roundtrip_is_bit_exact_and_canonical() {
        for s in [sample(), PluginState::default()] {
            let bytes = s.to_bytes();
            assert!(bytes.len() < 2048);
            let back = PluginState::from_bytes(&bytes).unwrap();
            for id in ParamId::ALL {
                assert_eq!(back.params.get(id).to_bits(), s.params.get(id).to_bits(), "{:?}", id);
            }
            assert_eq!(back.to_bytes(), bytes, "serializing again gives identical bytes");
        }
        // Range ends survive exactly too.
        for pick_max in [false, true] {
            let p = ParamValues(std::array::from_fn(|i| if pick_max { DESCRIPTORS[i].max } else { DESCRIPTORS[i].min }));
            assert_eq!(PluginState::from_bytes(&PluginState::new(p).to_bytes()).unwrap().params, p);
        }
    }

    /// The exact bytes of the default state. Changing them is a schema
    /// change: saved sessions hold these documents.
    #[test]
    fn default_document_bytes_are_pinned() {
        let expected = "{\n  \"format\": \"mandelbrot-state\",\n  \"version\": 1,\n  \"plugin\": \"com.leo-aa88.mandelbrot\",\n  \"params\": {\n    \"depth\": 3.0,\n    \"ratio\": 2.0,\n    \"offset\": 1.0,\n    \"branch_mix\": 0.5,\n    \"decay\": 0.55,\n    \"dispersion\": 0.15,\n    \"spread\": 0.3,\n    \"gain_db\": -12.0,\n    \"attack\": 0.02,\n    \"decay_time\": 0.25,\n    \"sustain\": 0.75,\n    \"release\": 0.35,\n    \"velocity_amp\": 0.7,\n    \"velocity_depth\": 1.0,\n    \"ratio_lfo_rate\": 0.2,\n    \"ratio_lfo_amount\": 0.0,\n    \"depth_lfo_rate\": 0.35,\n    \"depth_lfo_amount\": 0.0\n  }\n}\n";
        assert_eq!(String::from_utf8(PluginState::default().to_bytes()).unwrap(), expected);
    }

    #[test]
    fn compact_and_reordered_documents_are_the_same_state() {
        let s = PluginState::from_bytes(&doc_with(&default_params_json())).unwrap();
        assert_eq!(s, PluginState::default());
        // Key order does not matter; integers are numbers.
        let mut keys: Vec<String> = DESCRIPTORS.iter().rev().map(|d| format!("\"{}\":{}", d.key, number(d.default))).collect();
        keys[0] = "\"depth_lfo_amount\":0".into();
        let reordered = format!(r#"{{"params":{{{}}},"plugin":"{CLAP_ID}","version":1,"format":"{STATE_FORMAT}"}}"#, keys.join(","));
        assert_eq!(PluginState::from_bytes(reordered.as_bytes()).unwrap(), PluginState::default());
    }

    #[test]
    fn rejects_wrong_identity_type_and_version() {
        let text = String::from_utf8(PluginState::default().to_bytes()).unwrap();
        let cases = [
            (text.replace(STATE_FORMAT, PRESET_FORMAT), StateError::WrongFormat),
            (text.replace(STATE_FORMAT, "event-horizon-state"), StateError::WrongFormat),
            (text.replace(CLAP_ID, "com.leo-aa88.event-horizon"), StateError::WrongPlugin),
            (text.replace("\"version\": 1", "\"version\": 2"), StateError::UnsupportedVersion),
            (text.replace("\"version\": 1", "\"version\": 0"), StateError::UnsupportedVersion),
            (text.replace("\"version\": 1", "\"version\": \"1\""), StateError::UnsupportedVersion),
            (text.replace("\"version\": 1", "\"version\": 1.5"), StateError::UnsupportedVersion),
            (text.replace("  \"version\": 1,\n", ""), StateError::UnsupportedVersion),
            (text.replace("  \"plugin\": \"com.leo-aa88.mandelbrot\",\n", ""), StateError::WrongPlugin),
            (text.replace("  \"format\": \"mandelbrot-state\",\n", ""), StateError::WrongFormat),
        ];
        for (t, want) in cases {
            assert_eq!(PluginState::from_bytes(t.as_bytes()).unwrap_err(), want, "{t}");
        }
    }

    #[test]
    fn rejects_malformed_truncated_and_duplicate_documents() {
        let good = PluginState::default().to_bytes();
        let mut malformed: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"null".to_vec(),
            b"[]".to_vec(),
            b"42".to_vec(),
            b"{".to_vec(),
            b"\xff\xfe\x00".to_vec(),
            doc_with(&default_params_json().replace("\"ratio\":2.0", "\"ratio\":2.0,\"ratio\":2.5")),
            doc_with(&default_params_json().replace("\"ratio\":2.0", "\"ratio\":1e999")),
            doc_with(&default_params_json().replace("\"ratio\":2.0", "\"ratio\":NaN")),
            doc_with(&default_params_json().replace("\"ratio\":2.0", "\"ratio\":Infinity")),
            format!(
                r#"{{"format":"{STATE_FORMAT}","format":"{STATE_FORMAT}","version":1,"plugin":"{CLAP_ID}","params":{}}}"#,
                default_params_json()
            )
            .into_bytes(),
            // Trailing garbage after a complete document.
            [good.as_slice(), b"{}"].concat(),
        ];
        // Every proper prefix of a valid document is rejected (truncation).
        for cut in (0..good.len() - 1).step_by(7) {
            malformed.push(good[..cut].to_vec());
        }
        for m in malformed {
            assert!(
                matches!(PluginState::from_bytes(&m), Err(StateError::Malformed(_))),
                "{:?} -> {:?}",
                String::from_utf8_lossy(&m),
                PluginState::from_bytes(&m)
            );
        }
        // Deep nesting is refused by the parser's recursion limit, not by a stack overflow.
        let deep = format!("{}{}", "[".repeat(20_000), "]".repeat(20_000));
        assert!(PluginState::from_bytes(format!(r#"{{"format":"{STATE_FORMAT}","x":{deep}}}"#).as_bytes()).is_err());
    }

    #[test]
    fn rejects_missing_unknown_and_out_of_range_values_without_clamping() {
        let all = default_params_json();
        // Missing each key in turn.
        for d in DESCRIPTORS.iter() {
            let without: Vec<String> =
                DESCRIPTORS.iter().filter(|o| o.key != d.key).map(|o| format!("\"{}\":{}", o.key, number(o.default))).collect();
            let doc = doc_with(&format!("{{{}}}", without.join(",")));
            assert_eq!(PluginState::from_bytes(&doc).unwrap_err(), StateError::MissingKey(format!("params.{}", d.key)));
        }
        // Unknown keys, at both levels.
        let extra = all.replacen('{', "{\"cutoff\":0.5,", 1);
        assert_eq!(PluginState::from_bytes(&doc_with(&extra)).unwrap_err(), StateError::UnknownKey("params.cutoff".into()));
        let top = format!(r#"{{"format":"{STATE_FORMAT}","version":1,"plugin":"{CLAP_ID}","params":{all},"ui":{{}}}}"#);
        assert_eq!(PluginState::from_bytes(top.as_bytes()).unwrap_err(), StateError::UnknownKey("ui".into()));
        let no_params = format!(r#"{{"format":"{STATE_FORMAT}","version":1,"plugin":"{CLAP_ID}"}}"#);
        assert_eq!(PluginState::from_bytes(no_params.as_bytes()).unwrap_err(), StateError::MissingKey("params".into()));
        // Out of range by the smallest margin, wrong types.
        for d in DESCRIPTORS.iter() {
            let key = format!("\"{}\":{}", d.key, number(d.default));
            for bad in [number(d.max + 1e-6), number(d.min - 1e-6), "\"1\"".into(), "null".into(), "true".into(), "[1]".into(), "{}".into()]
            {
                let doc = doc_with(&all.replace(&key, &format!("\"{}\":{bad}", d.key)));
                assert_eq!(
                    PluginState::from_bytes(&doc).unwrap_err(),
                    StateError::BadValue(format!("params.{}", d.key)),
                    "{} = {bad}",
                    d.key
                );
            }
        }
        for bad in ["[]", "3", "null", "\"x\""] {
            assert_eq!(PluginState::from_bytes(&doc_with(bad)).unwrap_err(), StateError::BadValue("params".into()));
        }
    }

    #[test]
    fn size_limit_is_enforced_before_parsing() {
        let mut big = doc_with(&default_params_json());
        big.resize(MAX_STATE_BYTES + 1, b' ');
        assert_eq!(PluginState::from_bytes(&big).unwrap_err(), StateError::TooLarge(MAX_STATE_BYTES + 1));
        // Exactly at the limit is parsed (trailing whitespace is fine).
        big.truncate(MAX_STATE_BYTES);
        assert_eq!(PluginState::from_bytes(&big).unwrap(), PluginState::default());
    }

    #[test]
    fn preset_roundtrip_names_and_rejections() {
        let p = Preset { name: "Glass “Cathédrale” 光".into(), params: sample().params };
        let bytes = p.to_bytes();
        let back = Preset::from_bytes(&bytes).unwrap();
        assert_eq!(back, p);
        assert_eq!(back.to_bytes(), bytes);
        // A state is not a preset and a preset is not a state.
        assert_eq!(Preset::from_bytes(&PluginState::default().to_bytes()).unwrap_err(), StateError::WrongFormat);
        assert_eq!(PluginState::from_bytes(&bytes).unwrap_err(), StateError::WrongFormat);
        let text = String::from_utf8(Preset { name: "A".into(), params: ParamValues::default() }.to_bytes()).unwrap();
        let with_name = |json_name: &str| text.replace("\"name\": \"A\"", &format!("\"name\": {json_name}"));
        // 128 bytes pass, 129 do not; the limit is bytes, not characters.
        assert!(Preset::from_bytes(with_name(&format!("\"{}\"", "x".repeat(128))).as_bytes()).is_ok());
        assert!(Preset::from_bytes(with_name(&format!("\"{}\"", "光".repeat(42))).as_bytes()).is_ok());
        for bad in [
            format!("\"{}\"", "x".repeat(129)),
            format!("\"{}\"", "光".repeat(43)),
            "\"\"".into(),
            "\"   \"".into(),
            "\" padded \"".into(),
            "\"tab\\tname\"".into(),
            "\"line\\nbreak\"".into(),
            "7".into(),
            "null".into(),
        ] {
            assert_eq!(Preset::from_bytes(with_name(&bad).as_bytes()).unwrap_err(), StateError::BadValue("name".into()), "{bad}");
        }
        assert_eq!(
            Preset::from_bytes(text.replace("  \"name\": \"A\",\n", "").as_bytes()).unwrap_err(),
            StateError::MissingKey("name".into())
        );
        assert_eq!(
            Preset::from_bytes(text.replace("\"name\": \"A\",", "\"name\": \"A\", \"author\": \"x\",").as_bytes()).unwrap_err(),
            StateError::UnknownKey("author".into())
        );
    }
}
