//! Text find-and-replace, ported from `filter_pdf.py` / `pdf-filter-rs`.
//!
//! Same content-stream scanner as `pdf-filter-rs` (text matrix, CTM, font,
//! size and fill colour per glyph; synthetic spaces for gaps > 0.18em;
//! line-end hyphen dropped; ligatures expanded; Base-14 advance widths
//! stand in when a standard font omits `/Widths`). For a match on one
//! line, every glyph from the match to the end of that line is removed
//! from Tj/TJ/'/" and the replacement plus the rest of the line is
//! redrawn sequentially in the closest Base-14 font at the match origin,
//! original size, Tz/Ts and colour. The replacement keeps its natural
//! width (never shrunk) and the following text moves right with it.
//!
//! Differences that reduce memory:
//!
//! * `replace_in_document` replaces inside an already-loaded document and
//!   does not save, so combined replace+filter is one load and one save
//!   (no `.replacing.pdf` intermediate);
//! * `replace_text` saves through a temp sibling + rename
//!   (`engine::save_document_via_temp`), never holding the output bytes in
//!   memory next to the document.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};

use crate::engine::{load_document, save_document_via_temp};

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

pub fn expand_ligatures(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{fb01}' => out.push_str("fi"),
            '\u{fb02}' => out.push_str("fl"),
            '\u{fb00}' => out.push_str("ff"),
            '\u{fb03}' => out.push_str("ffi"),
            '\u{fb04}' => out.push_str("ffl"),
            '\u{fb05}' | '\u{fb06}' => out.push_str("st"),
            c => out.push(c),
        }
    }
    out
}

fn nospace(text: &str) -> String {
    expand_ligatures(text)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn apply(m: &Matrix, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// `compose(outer, inner)` applies `inner` first, then `outer`.
fn compose(outer: &Matrix, inner: &Matrix) -> Matrix {
    [
        outer[0] * inner[0] + outer[2] * inner[1],
        outer[1] * inner[0] + outer[3] * inner[1],
        outer[0] * inner[2] + outer[2] * inner[3],
        outer[1] * inner[2] + outer[3] * inner[3],
        outer[0] * inner[4] + outer[2] * inner[5] + outer[4],
        outer[1] * inner[4] + outer[3] * inner[5] + outer[5],
    ]
}

fn fmt_num(x: f64) -> String {
    let x = if x.abs() < 0.00005 { 0.0 } else { x };
    if (x - x.round()).abs() < 0.00005 {
        format!("{}", x.round() as i64)
    } else {
        let s = format!("{x:.4}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s == "-0" {
            "0".to_string()
        } else {
            s.to_string()
        }
    }
}

fn as_f64(obj: &Object) -> Option<f64> {
    match obj {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

fn as_name(obj: &Object) -> Option<Vec<u8>> {
    match obj {
        Object::Name(n) => Some(n.clone()),
        _ => None,
    }
}

fn as_bytes(obj: &Object) -> Option<Vec<u8>> {
    match obj {
        Object::String(b, _) => Some(b.clone()),
        _ => None,
    }
}

/// Dereference (cloning) through references.
fn resolve(doc: &Document, obj: &Object) -> Object {
    let mut cur = obj.clone();
    for _ in 0..16 {
        if let Object::Reference(id) = cur {
            match doc.get_object(id) {
                Ok(o) => cur = o.clone(),
                Err(_) => break,
            }
        } else {
            break;
        }
    }
    cur
}

fn dict_get<'a>(doc: &Document, dict: &'a Dictionary, key: &[u8]) -> Option<Object> {
    match dict.get(key) {
        Ok(o) => Some(resolve(doc, o)),
        Err(_) => None,
    }
}

// ---------------------------------------------------------------------------
// WinAnsi encoding (for the replacement text drawn with Base-14 fonts)
// ---------------------------------------------------------------------------

fn winansi_byte(ch: char) -> u8 {
    match ch {
        '€' => 0x80,
        '‚' => 0x82,
        'ƒ' => 0x83,
        '„' => 0x84,
        '…' => 0x85,
        '†' => 0x86,
        '‡' => 0x87,
        'ˆ' => 0x88,
        '‰' => 0x89,
        'Š' => 0x8A,
        '‹' => 0x8B,
        'Œ' => 0x8C,
        'Ž' => 0x8E,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '˜' => 0x98,
        '™' => 0x99,
        'š' => 0x9A,
        '›' => 0x9B,
        'œ' => 0x9C,
        'ž' => 0x9E,
        'Ÿ' => 0x9F,
        c if (' '..='~').contains(&c) => c as u8,
        c if ('\u{a0}'..='\u{ff}').contains(&c) => c as u32 as u8,
        '\n' | '\r' | '\t' => b' ',
        _ => b'?',
    }
}

pub fn winansi_bytes(text: &str) -> Vec<u8> {
    text.chars().map(winansi_byte).collect()
}

fn winansi_char(byte: u8) -> char {
    // Inverse of the table above (plus Latin-1 identity elsewhere).
    match byte {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        b => b as char,
    }
}

fn escape_literal(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 8);
    for &b in bytes {
        match b {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(b);
            }
            0x20..=0x7e => out.push(b),
            _ => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Fonts: decoding glyph codes to Unicode, widths, BaseFont names
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct FontInfo {
    base_font: String,
    code_len: usize,
    /// code (big-endian integer) -> Unicode string (from ToUnicode)
    to_unicode: HashMap<u32, String>,
    /// simple fonts: code byte -> char (from Encoding/Differences)
    encoding: HashMap<u8, char>,
    widths: HashMap<u32, f64>,
    missing_width: f64,
    is_cid: bool,
}

impl FontInfo {
    fn decode(&self, code_bytes: &[u8]) -> Vec<char> {
        let code = code_bytes
            .iter()
            .fold(0u32, |acc, &b| (acc << 8) | b as u32);
        if let Some(s) = self.to_unicode.get(&code) {
            return s.chars().collect();
        }
        if self.code_len == 1 && !code_bytes.is_empty() {
            let b = code_bytes[0];
            if let Some(c) = self.encoding.get(&b) {
                return vec![*c];
            }
            return vec![b as char];
        }
        vec!['\u{fffd}']
    }

    fn width(&self, code_bytes: &[u8]) -> f64 {
        let code = code_bytes
            .iter()
            .fold(0u32, |acc, &b| (acc << 8) | b as u32);
        self.widths.get(&code).copied().unwrap_or(self.missing_width)
    }
}

fn glyph_name_to_char(name: &str) -> Option<char> {
    if name.len() == 1 {
        return name.chars().next();
    }
    if let Some(hex) = name.strip_prefix("uni").or_else(|| name.strip_prefix('u')) {
        if (4..=6).contains(&hex.len()) {
            if let Ok(n) = u32::from_str_radix(hex, 16) {
                return char::from_u32(n);
            }
        }
    }
    let c = match name {
        "space" => ' ',
        "hyphen" | "minus" => '-',
        "underscore" => '_',
        "fi" => '\u{fb01}',
        "fl" => '\u{fb02}',
        "ff" => '\u{fb00}',
        "ffi" => '\u{fb03}',
        "ffl" => '\u{fb04}',
        "period" => '.',
        "comma" => ',',
        "colon" => ':',
        "semicolon" => ';',
        "exclam" => '!',
        "question" => '?',
        "quotedbl" => '"',
        "quotesingle" => '\'',
        "quoteleft" => '`',
        "parenleft" => '(',
        "parenright" => ')',
        "bracketleft" => '[',
        "bracketright" => ']',
        "braceleft" => '{',
        "braceright" => '}',
        "slash" => '/',
        "backslash" => '\\',
        "ampersand" => '&',
        "asterisk" => '*',
        "plus" => '+',
        "equal" => '=',
        "less" => '<',
        "greater" => '>',
        "at" => '@',
        "numbersign" => '#',
        "dollar" => '$',
        "percent" => '%',
        "circumflex" => '^',
        "grave" => '`',
        "bar" => '|',
        "tilde" => '~',
        "bullet" => '•',
        "endash" => '–',
        "emdash" => '—',
        "quotedblleft" => '“',
        "quotedblright" => '”',
        "quoteleftsingle" => '‘',
        "quoteright" => '’',
        "ellipsis" => '…',
        "trademark" => '™',
        "Euro" => '€',
        "sterling" => '£',
        "yen" => '¥',
        "cent" => '¢',
        "copyright" => '©',
        "registered" => '®',
        "degree" => '°',
        "nbspace" | "nonbreakingspace" => '\u{a0}',
        _ => return None,
    };
    Some(c)
}

fn hex_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let clean = if clean.len() % 2 == 1 {
        format!("0{clean}")
    } else {
        clean
    };
    (0..clean.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&clean[i..i + 2], 16).ok())
        .collect()
}

fn code_of(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0u32, |acc, &b| (acc << 8) | b as u32)
}

fn unicode_from_cmap_bytes(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes.len() % 2 == 0 {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| ((c[0] as u16) << 8) | c[1] as u16)
            .collect();
        let s = String::from_utf16_lossy(&units);
        if !s.is_empty() && s.chars().all(|c| c != '\0') {
            return s;
        }
    }
    bytes.iter().map(|&b| b as char).collect()
}

/// Parse a ToUnicode CMap into (code -> unicode, code length in bytes).
fn parse_tounicode(content: &[u8]) -> (HashMap<u32, String>, Option<usize>) {
    let text = String::from_utf8_lossy(content);
    let mut map: HashMap<u32, String> = HashMap::new();
    let mut code_len: Option<usize> = None;

    let hex_tokens = |s: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut cur: Option<String> = None;
        for ch in s.chars() {
            match ch {
                '<' => {
                    cur = Some(String::new());
                }
                '>' => {
                    if let Some(c) = cur.take() {
                        out.push(c);
                    }
                }
                _ => {
                    if let Some(c) = cur.as_mut() {
                        if ch.is_ascii_hexdigit() {
                            c.push(ch);
                        }
                    }
                }
            }
        }
        out
    };

    for section_kind in ["codespacerange", "bfchar", "bfrange"] {
        let begin = format!("begin{section_kind}");
        let end = format!("end{section_kind}");
        let mut rest = &*text;
        while let Some(start) = rest.find(&begin) {
            let after = &rest[start + begin.len()..];
            let Some(stop_rel) = after.find(&end) else { break };
            let body = &after[..stop_rel];
            match section_kind {
                "codespacerange" => {
                    let toks = hex_tokens(body);
                    if let Some(first) = toks.first() {
                        code_len = Some((first.len() + 1) / 2);
                    }
                }
                "bfchar" => {
                    let toks = hex_tokens(body);
                    for pair in toks.chunks_exact(2) {
                        let src = hex_bytes(&pair[0]);
                        let dst = hex_bytes(&pair[1]);
                        map.insert(code_of(&src), unicode_from_cmap_bytes(&dst));
                    }
                }
                "bfrange" => {
                    // Entries end at newline; a destination may be an
                    // array of hex strings instead of a single hex.
                    for line in body.lines() {
                        let toks = hex_tokens(line);
                        if toks.len() < 3 {
                            continue;
                        }
                        if line.contains('[') && toks.len() > 3 {
                            let lo = code_of(&hex_bytes(&toks[0]));
                            for (i, dst_hex) in toks[2..].iter().enumerate() {
                                if let Some(code) = lo.checked_add(i as u32) {
                                    map.insert(
                                        code,
                                        unicode_from_cmap_bytes(&hex_bytes(dst_hex)),
                                    );
                                }
                            }
                        } else {
                            let lo_b = hex_bytes(&toks[0]);
                            let hi_b = hex_bytes(&toks[1]);
                            let lo = code_of(&lo_b);
                            let hi = code_of(&hi_b);
                            let dst = hex_bytes(&toks[2]);
                            let dst_code = code_of(&dst);
                            if hi >= lo && hi - lo < 0x10000 {
                                for code in lo..=hi {
                                    let offset = code - lo;
                                    let val = dst_code + offset;
                                    let nbytes = dst.len().max(1);
                                    let mut val_bytes = vec![0u8; nbytes];
                                    let mut v = val;
                                    for i in (0..nbytes).rev() {
                                        val_bytes[i] = (v & 0xff) as u8;
                                        v >>= 8;
                                    }
                                    map.insert(code, unicode_from_cmap_bytes(&val_bytes));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            rest = &after[stop_rel + end.len()..];
        }
    }
    (map, code_len)
}

fn stream_content(doc: &Document, obj: &Object) -> Option<Vec<u8>> {
    match obj {
        Object::Stream(s) => s
            .decompressed_content()
            .ok()
            .filter(|c| !c.is_empty())
            .or_else(|| Some(s.content.clone())),
        _ => {
            let _ = doc;
            None
        }
    }
}

fn parse_simple_widths(doc: &Document, dict: &Dictionary, info: &mut FontInfo) {
    let first_char = dict_get(doc, dict, b"FirstChar")
        .and_then(|o| as_f64(&o))
        .unwrap_or(0.0) as u32;
    if let Some(Object::Array(widths)) = dict_get(doc, dict, b"Widths") {
        for (i, w) in widths.iter().enumerate() {
            if let Some(v) = as_f64(&resolve(doc, w)) {
                info.widths.insert(first_char + i as u32, v);
            }
        }
    }
    if info.widths.is_empty() {
        // No Widths array (reportlab and other producers omit it for the
        // standard-14 fonts): fall back to the built-in Base-14 metrics.
        let family = builtin_font_name(&info.base_font);
        for code in 32u32..=255 {
            let w = crate::base14_widths::text_width_em(family, &[code as u8]);
            if w > 0.0 {
                info.widths.insert(code, w);
            }
        }
    }
    if let Some(Object::Dictionary(fd)) = dict_get(doc, dict, b"FontDescriptor") {
        if let Some(mw) = dict_get(doc, &fd, b"MissingWidth").and_then(|o| as_f64(&o)) {
            info.missing_width = mw;
        }
    }
}

fn parse_cid_widths(doc: &Document, dict: &Dictionary, info: &mut FontInfo) {
    info.missing_width = dict_get(doc, dict, b"DW")
        .and_then(|o| as_f64(&o))
        .unwrap_or(1000.0);
    let Some(Object::Array(w)) = dict_get(doc, dict, b"W") else {
        return;
    };
    let nums: Vec<Object> = w.iter().map(|o| resolve(doc, o)).collect();
    let mut i = 0;
    while i < nums.len() {
        let Some(c) = as_f64(&nums[i]) else {
            i += 1;
            continue;
        };
        match nums.get(i + 1) {
            Some(Object::Array(arr)) => {
                for (k, wo) in arr.iter().enumerate() {
                    if let Some(v) = as_f64(&resolve(doc, wo)) {
                        info.widths.insert(c as u32 + k as u32, v);
                    }
                }
                i += 2;
            }
            Some(second) => {
                if let (Some(last), Some(width)) =
                    (as_f64(second), nums.get(i + 2).and_then(as_f64))
                {
                    let (lo, hi) = (c as u32, last as u32);
                    if hi >= lo && hi - lo < 0x100000 {
                        for code in lo..=hi {
                            info.widths.insert(code, width);
                        }
                    }
                    i += 3;
                } else {
                    i += 1;
                }
            }
            None => break,
        }
    }
}

fn parse_encoding(doc: &Document, dict: &Dictionary, info: &mut FontInfo) {
    let Some(enc) = dict_get(doc, dict, b"Encoding") else {
        return;
    };
    let mut base_name: Vec<u8> = Vec::new();
    let mut differences: Option<Vec<Object>> = None;
    match &enc {
        Object::Name(n) => base_name = n.clone(),
        Object::Dictionary(d) => {
            if let Some(Object::Name(n)) = dict_get(doc, d, b"BaseEncoding") {
                base_name = n;
            }
            if let Some(Object::Array(a)) = dict_get(doc, d, b"Differences") {
                differences = Some(a);
            }
        }
        _ => {}
    }
    let is_winansi = base_name == b"WinAnsiEncoding";
    for b in 0u16..=255 {
        let byte = b as u8;
        let ch = if is_winansi {
            winansi_char(byte)
        } else {
            byte as char
        };
        info.encoding.insert(byte, ch);
    }
    if let Some(diff) = differences {
        let mut code: u32 = 0;
        for item in &diff {
            let item = resolve(doc, item);
            match item {
                Object::Integer(n) => code = n as u32,
                Object::Name(n) => {
                    if code <= 255 {
                        let name = String::from_utf8_lossy(&n).into_owned();
                        if let Some(ch) = glyph_name_to_char(&name) {
                            info.encoding.insert(code as u8, ch);
                        }
                    }
                    code += 1;
                }
                _ => {}
            }
        }
    }
}

fn strip_subset_prefix(name: &str) -> String {
    if name.len() > 7 && name.as_bytes().get(6) == Some(&b'+') {
        let prefix = &name[..6];
        if prefix.chars().all(|c| c.is_ascii_uppercase()) {
            return name[7..].to_string();
        }
    }
    name.to_string()
}

fn parse_font(doc: &Document, font_dict: &Dictionary) -> FontInfo {
    let mut info = FontInfo {
        code_len: 1,
        missing_width: 600.0,
        ..Default::default()
    };
    let subtype = dict_get(doc, font_dict, b"Subtype")
        .and_then(|o| as_name(&o))
        .unwrap_or_default();
    let mut basefont = dict_get(doc, font_dict, b"BaseFont")
        .and_then(|o| as_name(&o))
        .map(|n| String::from_utf8_lossy(&n).into_owned())
        .unwrap_or_default();
    info.base_font = strip_subset_prefix(&basefont);

    // Widths source: the font dict itself, or the CID descendant.
    let mut widths_dict: Dictionary = font_dict.clone();
    if subtype == b"Type0" {
        info.is_cid = true;
        info.code_len = 2;
        info.missing_width = 1000.0;
        if let Some(Object::Array(desc)) = dict_get(doc, font_dict, b"DescendantFonts") {
            if let Some(first) = desc.first() {
                if let Object::Dictionary(d) = resolve(doc, first) {
                    if basefont.is_empty() {
                        basefont = dict_get(doc, &d, b"BaseFont")
                            .and_then(|o| as_name(&o))
                            .map(|n| String::from_utf8_lossy(&n).into_owned())
                            .unwrap_or_default();
                    }
                    widths_dict = d;
                }
            }
        }
        parse_cid_widths(doc, &widths_dict, &mut info);
    } else {
        parse_simple_widths(doc, &widths_dict, &mut info);
        parse_encoding(doc, font_dict, &mut info);
    }

    if let Some(tu) = dict_get(doc, font_dict, b"ToUnicode") {
        if let Some(bytes) = stream_content(doc, &tu) {
            let (map, len) = parse_tounicode(&bytes);
            if !map.is_empty() {
                info.to_unicode = map;
            }
            if let Some(l) = len {
                if l > 0 {
                    info.code_len = l;
                }
            }
        }
    }
    info.base_font = strip_subset_prefix(&basefont);
    info
}

/// Closest Base-14 font for a font name (mirrors `_builtin_font_name`).
pub fn builtin_font_name(span_font: &str) -> &'static str {
    let f = span_font.to_lowercase();
    let bold = f.contains("bold");
    let italic = f.contains("italic") || f.contains("oblique");
    if f.contains("times") || f.contains("roman") {
        if bold && italic {
            "Times-BoldItalic"
        } else if bold {
            "Times-Bold"
        } else if italic {
            "Times-Italic"
        } else {
            "Times-Roman"
        }
    } else if f.contains("courier") {
        if bold && italic {
            "Courier-BoldOblique"
        } else if bold {
            "Courier-Bold"
        } else if italic {
            "Courier-Oblique"
        } else {
            "Courier"
        }
    } else if bold && italic {
        "Helvetica-BoldOblique"
    } else if bold {
        "Helvetica-Bold"
    } else if italic {
        "Helvetica-Oblique"
    } else {
        "Helvetica"
    }
}

// ---------------------------------------------------------------------------
// Character-stream scan
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum OperandRef {
    Single(usize),
    ArrayElem(usize),
}

#[derive(Clone)]
struct CodeInfo {
    op_idx: usize,
    operand: OperandRef,
    byte_start: usize,
    byte_len: usize,
}

#[derive(Clone)]
struct Token {
    ch: char,
    code: Option<usize>,
    removed: bool,
    #[allow(dead_code)]
    x: f64,
    #[allow(dead_code)]
    y: f64,
    eff_size: f64,
    font_size: f64,
    tz: f64,
    rise: f64,
    matrix: Matrix,
    color: String,
    font_res: Option<Vec<u8>>,
}

#[derive(Clone)]
struct TextState {
    ctm: Matrix,
    tm: Matrix,
    tlm: Matrix,
    font_name: Option<Vec<u8>>,
    font_size: f64,
    leading: f64,
    tc: f64,
    tw: f64,
    tz: f64,
    ts: f64,
    color: String,
    cs_name: Option<Vec<u8>>,
}

impl Default for TextState {
    fn default() -> Self {
        TextState {
            ctm: IDENTITY,
            tm: IDENTITY,
            tlm: IDENTITY,
            font_name: None,
            font_size: 0.0,
            leading: 0.0,
            tc: 0.0,
            tw: 0.0,
            tz: 100.0,
            ts: 0.0,
            color: "0 g".to_string(),
            cs_name: None,
        }
    }
}

struct Scanner<'a> {
    fonts: &'a HashMap<Vec<u8>, FontInfo>,
    tokens: Vec<Token>,
    codes: Vec<CodeInfo>,
    last_glyph_origin: Option<(f64, f64)>,
    last_line_origin: Option<(f64, f64)>,
    last_advance_user: f64,
    last_char: Option<char>,
    last_eff_size: f64,
    pending_newline: bool,
    positioned: bool,
}

impl<'a> Scanner<'a> {
    fn new(fonts: &'a HashMap<Vec<u8>, FontInfo>) -> Self {
        Scanner {
            fonts,
            tokens: Vec::new(),
            codes: Vec::new(),
            last_glyph_origin: None,
            last_line_origin: None,
            last_advance_user: 0.0,
            last_char: None,
            last_eff_size: 11.0,
            pending_newline: false,
            positioned: false,
        }
    }

    fn maybe_newline(&mut self, state: &TextState, glyph_origin: (f64, f64), eff_size: f64) {
        let line_origin = apply(&compose(&state.ctm, &state.tlm), 0.0, 0.0);
        let line_changed = match self.last_line_origin {
            Some(prev) => {
                (line_origin.1 - prev.1).abs() > 0.4 * eff_size.max(1.0)
                    || (self.positioned
                        && (glyph_origin.1
                            - self
                                .last_glyph_origin
                                .map(|o| o.1)
                                .unwrap_or(glyph_origin.1))
                        .abs()
                            > 0.4 * eff_size.max(1.0)
                        && (line_origin.1 - prev.1).abs() > 0.1)
            }
            None => false,
        };
        if self.pending_newline || line_changed {
            // Hyphen at end of previous line: drop it (and the separator),
            // exactly like the Python tokeniser.
            let mut hyphen_idx = None;
            for (i, tok) in self.tokens.iter().enumerate().rev() {
                if tok.removed {
                    continue;
                }
                if tok.ch == '\n' {
                    break;
                }
                if tok.ch.is_whitespace() {
                    continue;
                }
                if tok.ch == '-' {
                    hyphen_idx = Some(i);
                }
                break;
            }
            if let Some(i) = hyphen_idx {
                self.tokens[i].removed = true;
            } else if !self.tokens.is_empty() {
                self.tokens.push(Token {
                    ch: '\n',
                    code: None,
                    removed: false,
                    x: glyph_origin.0,
                    y: glyph_origin.1,
                    eff_size,
                    font_size: state.font_size,
                    tz: state.tz,
                    rise: state.ts,
                    matrix: IDENTITY,
                    color: state.color.clone(),
                    font_res: state.font_name.clone(),
                });
            }
        }
        self.last_line_origin = Some(line_origin);
    }

    /// Show one string (from Tj/TJ/'/"). `state` is advanced in place.
    #[allow(clippy::too_many_arguments)]
    fn show_string(
        &mut self,
        state: &mut TextState,
        bytes: &[u8],
        op_idx: usize,
        operand: OperandRef,
        tj_adjust_before: f64,
    ) {
        if tj_adjust_before != 0.0 {
            let adv = -tj_adjust_before / 1000.0 * state.font_size * (state.tz / 100.0);
            state.tm = compose(&state.tm, &[1.0, 0.0, 0.0, 1.0, adv, 0.0]);
        }
        // Reference the font map instead of cloning a FontInfo (with its
        // ToUnicode/width maps) for every shown string, which was a large
        // per-glyph allocation cost on text-heavy pages.
        let fallback;
        let font = match state.font_name.as_ref().and_then(|n| self.fonts.get(n)) {
            Some(f) => f,
            None => {
                fallback = FontInfo {
                    code_len: 1,
                    missing_width: 600.0,
                    ..Default::default()
                };
                &fallback
            }
        };
        let code_len = font.code_len.max(1);
        let font_size = if state.font_size > 0.0 {
            state.font_size
        } else {
            11.0
        };
        let combined = compose(&state.ctm, &state.tm);
        let yscale = (combined[1] * combined[1] + combined[3] * combined[3]).sqrt();
        let eff_size = font_size * yscale;
        let first_origin = apply(&combined, 0.0, state.ts);
        self.maybe_newline(state, first_origin, eff_size);
        self.pending_newline = false;

        let mut offset = 0usize;
        while offset < bytes.len() {
            let take = code_len.min(bytes.len() - offset);
            let code_bytes = &bytes[offset..offset + take];
            let matrix = compose(&state.ctm, &state.tm);
            let origin = apply(&matrix, 0.0, state.ts);
            let xscale = (matrix[0] * matrix[0] + matrix[1] * matrix[1]).sqrt();
            let dir = if xscale > 1e-9 {
                (matrix[0] / xscale, matrix[1] / xscale)
            } else {
                (1.0, 0.0)
            };
            let decoded = font.decode(code_bytes);

            // Synthetic space from the glyph gap (> max(1.5pt, 0.18em)).
            if let (Some(prev_origin), Some(prev_ch)) = (self.last_glyph_origin, self.last_char) {
                let first_ch = decoded.first().copied();
                if let Some(fc) = first_ch {
                    if !prev_ch.is_whitespace() && !fc.is_whitespace() {
                        let dist =
                            (origin.0 - prev_origin.0) * dir.0 + (origin.1 - prev_origin.1) * dir.1;
                        let gap = dist - self.last_advance_user;
                        let threshold = (1.5f64).max(self.last_eff_size * 0.18);
                        if gap > threshold {
                            self.tokens.push(Token {
                                ch: ' ',
                                code: None,
                                removed: false,
                                x: origin.0,
                                y: origin.1,
                                eff_size,
                                font_size,
                                tz: state.tz,
                                rise: state.ts,
                                matrix,
                                color: state.color.clone(),
                                font_res: state.font_name.clone(),
                            });
                        }
                    }
                }
            }

            let code_idx = self.codes.len();
            self.codes.push(CodeInfo {
                op_idx,
                operand,
                byte_start: offset,
                byte_len: take,
            });
            for &ch in &decoded {
                for ech in expand_ligatures(&ch.to_string()).chars() {
                    self.tokens.push(Token {
                        ch: ech,
                        code: Some(code_idx),
                        removed: false,
                        x: origin.0,
                        y: origin.1,
                        eff_size,
                        font_size,
                        tz: state.tz,
                        rise: state.ts,
                        matrix,
                        color: state.color.clone(),
                        font_res: state.font_name.clone(),
                    });
                }
            }
            if decoded.is_empty() {
                self.tokens.push(Token {
                    ch: '\u{fffd}',
                    code: Some(code_idx),
                    removed: false,
                    x: origin.0,
                    y: origin.1,
                    eff_size,
                    font_size,
                    tz: state.tz,
                    rise: state.ts,
                    matrix,
                    color: state.color.clone(),
                    font_res: state.font_name.clone(),
                });
            }

            let width = font.width(code_bytes);
            let mut adv = width / 1000.0 * font_size * (state.tz / 100.0) + state.tc;
            if code_len == 1 && code_bytes.first() == Some(&32) {
                adv += state.tw;
            }
            self.last_advance_user = adv * xscale;
            self.last_glyph_origin = Some(origin);
            self.last_char = decoded.first().copied();
            self.last_eff_size = eff_size;
            state.tm = compose(&state.tm, &[1.0, 0.0, 0.0, 1.0, adv, 0.0]);

            offset += take;
        }
        self.positioned = false;
    }
}

fn numbers(op: &Operation) -> Vec<f64> {
    op.operands.iter().filter_map(as_f64).collect()
}

fn scan_page(
    content: &Content<Vec<Operation>>,
    fonts: &HashMap<Vec<u8>, FontInfo>,
) -> (Vec<Token>, Vec<CodeInfo>) {
    let mut scanner = Scanner::new(fonts);
    let mut state = TextState::default();
    let mut stack: Vec<TextState> = Vec::new();

    for (op_idx, op) in content.operations.iter().enumerate() {
        match op.operator.as_str() {
            "q" => stack.push(state.clone()),
            "Q" => {
                if let Some(saved) = stack.pop() {
                    // Tm/Tlm are text-object state, not saved by q/Q.
                    let (tm, tlm) = (state.tm, state.tlm);
                    state = saved;
                    state.tm = tm;
                    state.tlm = tlm;
                }
            }
            "cm" => {
                let n = numbers(op);
                if n.len() >= 6 {
                    let m: Matrix = [n[0], n[1], n[2], n[3], n[4], n[5]];
                    state.ctm = compose(&state.ctm, &m);
                }
            }
            "BT" => {
                state.tm = IDENTITY;
                state.tlm = IDENTITY;
                scanner.positioned = true;
            }
            "ET" => {
                scanner.positioned = true;
            }
            "Td" | "TD" => {
                let n = numbers(op);
                if n.len() >= 2 {
                    let (tx, ty) = (n[0], n[1]);
                    state.tlm = compose(&state.tlm, &[1.0, 0.0, 0.0, 1.0, tx, ty]);
                    state.tm = state.tlm;
                    if ty != 0.0 {
                        scanner.pending_newline = true;
                    }
                    if op.operator == "TD" {
                        state.leading = -ty;
                    }
                    scanner.positioned = true;
                }
            }
            "Tm" => {
                let n = numbers(op);
                if n.len() >= 6 {
                    state.tm = [n[0], n[1], n[2], n[3], n[4], n[5]];
                    state.tlm = state.tm;
                    scanner.positioned = true;
                }
            }
            "T*" => {
                state.tlm = compose(&state.tlm, &[1.0, 0.0, 0.0, 1.0, 0.0, -state.leading]);
                state.tm = state.tlm;
                scanner.pending_newline = true;
                scanner.positioned = true;
            }
            "Tf" => {
                if let Some(name) = op.operands.first().and_then(as_name) {
                    state.font_name = Some(name);
                }
                if let Some(sz) = op.operands.get(1).and_then(as_f64) {
                    state.font_size = sz;
                }
            }
            "TL" => {
                if let Some(v) = op.operands.first().and_then(as_f64) {
                    state.leading = v;
                }
            }
            "Tc" => {
                if let Some(v) = op.operands.first().and_then(as_f64) {
                    state.tc = v;
                }
            }
            "Tw" => {
                if let Some(v) = op.operands.first().and_then(as_f64) {
                    state.tw = v;
                }
            }
            "Tz" => {
                if let Some(v) = op.operands.first().and_then(as_f64) {
                    state.tz = v;
                }
            }
            "Ts" => {
                if let Some(v) = op.operands.first().and_then(as_f64) {
                    state.ts = v;
                }
            }
            "rg" => {
                state.color = format!(
                    "{} {} {} rg",
                    fmt_num(op.operands.first().and_then(as_f64).unwrap_or(0.0)),
                    fmt_num(op.operands.get(1).and_then(as_f64).unwrap_or(0.0)),
                    fmt_num(op.operands.get(2).and_then(as_f64).unwrap_or(0.0))
                );
                state.cs_name = None;
            }
            "g" => {
                state.color = format!(
                    "{} g",
                    fmt_num(op.operands.first().and_then(as_f64).unwrap_or(0.0))
                );
                state.cs_name = None;
            }
            "k" => {
                let vals: Vec<String> = op
                    .operands
                    .iter()
                    .filter_map(as_f64)
                    .map(fmt_num)
                    .collect();
                state.color = format!("{} k", vals.join(" "));
                state.cs_name = None;
            }
            "cs" => {
                if let Some(name) = op.operands.first().and_then(as_name) {
                    state.cs_name = Some(name);
                }
            }
            "sc" | "scn" => {
                let vals: Vec<String> = op
                    .operands
                    .iter()
                    .filter_map(as_f64)
                    .map(fmt_num)
                    .collect();
                state.color = match &state.cs_name {
                    Some(cs) => format!(
                        "{} cs {} {}",
                        String::from_utf8_lossy(cs),
                        vals.join(" "),
                        op.operator
                    ),
                    None => format!("{} {}", vals.join(" "), op.operator),
                };
            }
            "Tj" | "'" => {
                if let Some(bytes) = op.operands.first().and_then(as_bytes) {
                    scanner.show_string(&mut state, &bytes, op_idx, OperandRef::Single(0), 0.0);
                }
            }
            "\"" => {
                if let Some(bytes) = op.operands.get(2).and_then(as_bytes) {
                    scanner.show_string(&mut state, &bytes, op_idx, OperandRef::Single(2), 0.0);
                }
            }
            "TJ" => {
                if let Some(Object::Array(arr)) = op.operands.first() {
                    for (elem_idx, elem) in arr.iter().enumerate() {
                        if let Some(bytes) = as_bytes(elem) {
                            scanner.show_string(
                                &mut state,
                                &bytes,
                                op_idx,
                                OperandRef::ArrayElem(elem_idx),
                                0.0,
                            );
                        } else if let Some(num) = as_f64(elem) {
                            // Apply immediately so positions track if the
                            // array ends with a number (harmless either way).
                            let adv = -num / 1000.0 * state.font_size * (state.tz / 100.0);
                            state.tm = compose(&state.tm, &[1.0, 0.0, 0.0, 1.0, adv, 0.0]);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (scanner.tokens, scanner.codes)
}

// ---------------------------------------------------------------------------
// Occurrence finding (mirrors `_char_occurrences`)
// ---------------------------------------------------------------------------

fn find_occurrences(tokens: &[Token], find_text: &str, ignore_case: bool) -> Vec<Vec<usize>> {
    let needle_src = expand_ligatures(find_text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("\n");
    let needle_str = if ignore_case {
        needle_src.to_lowercase()
    } else {
        needle_src
    };
    if needle_str.trim().is_empty() {
        return Vec::new();
    }
    let needle: Vec<char> = needle_str.chars().collect();

    let mut norm: Vec<char> = Vec::new();
    let mut norm_tok: Vec<i64> = Vec::new();
    for (i, tok) in tokens.iter().enumerate() {
        if tok.removed {
            continue;
        }
        if tok.ch.is_whitespace() {
            if !norm.is_empty() && *norm.last().unwrap() != '\n' {
                norm.push('\n');
                norm_tok.push(-1);
            }
        } else if ignore_case {
            for lc in tok.ch.to_lowercase() {
                norm.push(lc);
                norm_tok.push(i as i64);
            }
        } else {
            norm.push(tok.ch);
            norm_tok.push(i as i64);
        }
    }

    let mut occurrences = Vec::new();
    if needle.is_empty() || needle.len() > norm.len() {
        return occurrences;
    }
    let mut start = 0usize;
    while start + needle.len() <= norm.len() {
        if norm[start..start + needle.len()] == needle[..] {
            let mut toks: Vec<usize> = Vec::new();
            for k in start..start + needle.len() {
                if norm_tok[k] >= 0 {
                    let t = norm_tok[k] as usize;
                    if toks.last() != Some(&t) {
                        toks.push(t);
                    }
                }
            }
            occurrences.push(toks);
            start += needle.len();
        } else {
            start += 1;
        }
    }
    occurrences
}

// ---------------------------------------------------------------------------
// Editing operands and drawing the replacement
// ---------------------------------------------------------------------------

fn trimmed_bytes(bytes: &[u8], ranges: &[(usize, usize)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut ranges: Vec<(usize, usize)> = ranges.to_vec();
    ranges.sort();
    let mut cursor = 0usize;
    for (s, e) in ranges {
        let s = s.min(bytes.len());
        let e = e.min(bytes.len());
        if s > cursor {
            out.extend_from_slice(&bytes[cursor..s]);
        }
        cursor = cursor.max(e);
    }
    if cursor < bytes.len() {
        out.extend_from_slice(&bytes[cursor..]);
    }
    out
}

fn apply_deletions(
    operations: &mut [Operation],
    codes: &[CodeInfo],
    delete: &HashSet<usize>,
) {
    // Group deleted ranges per (op, operand).
    let mut by_operand: HashMap<(usize, OperandRef), Vec<(usize, usize)>> = HashMap::new();
    for &ci in delete.iter() {
        let c = &codes[ci];
        by_operand
            .entry((c.op_idx, c.operand))
            .or_default()
            .push((c.byte_start, c.byte_start + c.byte_len));
    }
    for ((op_idx, operand), ranges) in by_operand {
        let Some(op) = operations.get_mut(op_idx) else {
            continue;
        };
        match operand {
            OperandRef::Single(idx) => {
                if let Some(bytes) = op.operands.get(idx).and_then(as_bytes) {
                    let new = trimmed_bytes(&bytes, &ranges);
                    op.operands[idx] = Object::String(new, StringFormat::Literal);
                }
            }
            OperandRef::ArrayElem(_) => {
                // Rebuilt once per TJ op below.
            }
        }
    }
    // TJ arrays: rebuild each affected array.
    let mut tj_ops: HashSet<usize> = HashSet::new();
    for &ci in delete.iter() {
        if matches!(codes[ci].operand, OperandRef::ArrayElem(_)) {
            tj_ops.insert(codes[ci].op_idx);
        }
    }
    for op_idx in tj_ops {
        let Some(op) = operations.get_mut(op_idx) else {
            continue;
        };
        let Some(Object::Array(arr)) = op.operands.first().cloned() else {
            continue;
        };
        // Which elements become empty strings?
        let mut elem_ranges: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        for &ci in delete.iter() {
            let c = &codes[ci];
            if c.op_idx == op_idx {
                if let OperandRef::ArrayElem(ei) = c.operand {
                    elem_ranges
                        .entry(ei)
                        .or_default()
                        .push((c.byte_start, c.byte_start + c.byte_len));
                }
            }
        }
        // Strings that become empty are dropped together with the numeric
        // adjustments that surrounded them: a TJ number is either kerning
        // after the previous string or a gap before the next string, so
        // keeping a number next to a dropped string would shift the
        // remaining text (Word puts e.g. "-25(2025)" after "(Juli )").
        let mut new_arr: Vec<Object> = Vec::new();
        let mut pending_numbers: Vec<Object> = Vec::new();
        for (ei, elem) in arr.iter().enumerate() {
            if let Some(bytes) = as_bytes(elem) {
                let ranges = elem_ranges.get(&ei).cloned().unwrap_or_default();
                let trimmed = trimmed_bytes(&bytes, &ranges);
                if trimmed.is_empty() {
                    // Drop the numbers that led up to this removed string.
                    pending_numbers.clear();
                } else {
                    new_arr.append(&mut pending_numbers);
                    new_arr.push(Object::String(trimmed, StringFormat::Literal));
                }
            } else if as_f64(elem).is_some() {
                // Hold until we know whether the following string survives.
                pending_numbers.push(elem.clone());
            } else {
                new_arr.append(&mut pending_numbers);
                new_arr.push(elem.clone());
            }
        }
        // Trailing numbers after the last string are trailing kerning of the
        // last kept string: keep them only if the last string survived.
        let last_kept_is_string = arr
            .iter()
            .rev()
            .find(|e| as_bytes(e).is_some() || as_f64(e).is_none())
            .map(|e| matches!(e, Object::String(..) | Object::Name(_)))
            .unwrap_or(false);
        let last_string_survived = arr
            .iter()
            .enumerate()
            .rev()
            .find_map(|(ei, e)| as_bytes(e).map(|b| {
                let ranges = elem_ranges.get(&ei).cloned().unwrap_or_default();
                trimmed_bytes(&b, &ranges)
            }))
            .map(|b| !b.is_empty())
            .unwrap_or(false);
        if last_kept_is_string && last_string_survived {
            new_arr.append(&mut pending_numbers);
        }
        op.operands[0] = Object::Array(new_arr);
    }
}

fn make_base14_font_object(base_font: &str) -> Object {
    let mut dict = Dictionary::new();
    dict.set(b"Type", Object::Name(b"Font".to_vec()));
    dict.set(b"Subtype", Object::Name(b"Type1".to_vec()));
    dict.set(b"BaseFont", Object::Name(base_font.as_bytes().to_vec()));
    dict.set(b"Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
    Object::Dictionary(dict)
}

/// Look up an existing Base-14 font resource on the page, or add it.
/// Returns the resource name (without the leading slash).
fn ensure_base14_font(
    doc: &mut Document,
    page_id: ObjectId,
    base_font: &str,
) -> Result<Vec<u8>, String> {
    let clean: String = base_font.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let base_name = format!("PF{clean}");
    for attempt in 0..100u32 {
        let candidate = if attempt == 0 {
            base_name.clone()
        } else {
            format!("{base_name}{attempt}")
        };
        let candidate_bytes = candidate.as_bytes().to_vec();

        // Inspect current Font resources (cloned out of the borrow).
        let font_entry: Option<Object> = {
            let resources = doc
                .get_or_create_resources(page_id)
                .map_err(|e| format!("{e}"))?
                .clone();
            match resources {
                Object::Dictionary(d) => d.get(b"Font").ok().cloned(),
                _ => None,
            }
        };
        let mut font_dict_existing: Option<Dictionary> = None;
        let mut font_ref_id: Option<ObjectId> = None;
        match &font_entry {
            None => {}
            Some(Object::Dictionary(d)) => font_dict_existing = Some(d.clone()),
            Some(Object::Reference(id)) => {
                font_ref_id = Some(*id);
                if let Ok(Object::Dictionary(d)) = doc.get_object(*id) {
                    font_dict_existing = Some(d.clone());
                }
            }
            Some(_) => return Err("unsupported page Font resource entry".to_string()),
        }

        if let Some(existing) = &font_dict_existing {
            if let Ok(o) = existing.get(candidate_bytes.as_slice()) {
                let resolved = resolve(doc, o);
                let existing_base = match &resolved {
                    Object::Reference(id) => doc
                        .get_object(*id)
                        .ok()
                        .and_then(|o| match o {
                            Object::Dictionary(d) => d
                                .get(b"BaseFont")
                                .ok()
                                .and_then(|x| as_name(&resolve(doc, x))),
                            _ => None,
                        })
                        .unwrap_or_default(),
                    Object::Dictionary(d) => d
                        .get(b"BaseFont")
                        .ok()
                        .and_then(|x| as_name(&resolve(doc, x)))
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                if existing_base == base_font.as_bytes() {
                    return Ok(candidate_bytes);
                }
                continue; // name taken by another font: try next suffix
            }
        }

        // Add a new font object and register it.
        let font_obj_id = doc.add_object(make_base14_font_object(base_font));
        let font_ref = Object::Reference(font_obj_id);
        match font_ref_id {
            Some(fid) => {
                if let Ok(Object::Dictionary(d)) = doc.get_object_mut(fid) {
                    d.set(candidate_bytes.as_slice(), font_ref);
                }
            }
            None => {
                let mut font_dict = font_dict_existing.unwrap_or_else(Dictionary::new);
                font_dict.set(candidate_bytes.as_slice(), font_ref);
                let resources = doc
                    .get_or_create_resources(page_id)
                    .map_err(|e| format!("{e}"))?;
                if let Object::Dictionary(d) = resources {
                    d.set(b"Font", Object::Dictionary(font_dict));
                }
            }
        }
        return Ok(candidate_bytes);
    }
    Err("could not allocate a font resource name".to_string())
}

// ---------------------------------------------------------------------------
// replace_in_document / replace_text
// ---------------------------------------------------------------------------

/// Replace occurrences inside an already-loaded document, in place.
/// Does not save: the caller can filter the same document and save once
/// (this is what removes the `.replacing.pdf` intermediate).
#[derive(Clone, PartialEq)]
struct RunStyle {
    base_font: String,
    size: f64,
    tz: f64,
    rise: f64,
    color: String,
}

struct DrawRun {
    matrix: Matrix,
    style: RunStyle,
    bytes: Vec<u8>,
}

fn token_style(tok: &Token, fonts: &HashMap<Vec<u8>, FontInfo>) -> RunStyle {
    let base_font = tok
        .font_res
        .as_ref()
        .and_then(|n| fonts.get(n))
        .map(|f| builtin_font_name(&f.base_font).to_string())
        .unwrap_or_else(|| "Helvetica".to_string());
    RunStyle {
        base_font,
        size: if tok.font_size > 0.0 {
            tok.font_size
        } else {
            tok.eff_size
        },
        tz: tok.tz,
        rise: tok.rise,
        color: tok.color.clone(),
    }
}

fn run_advance(style: &RunStyle, bytes: &[u8]) -> f64 {
    crate::base14_widths::text_width_em(&style.base_font, bytes) / 1000.0
        * style.size
        * (style.tz / 100.0)
}

fn flush_current(
    current: &mut Option<(RunStyle, Vec<u8>)>,
    base_matrix: &Matrix,
    pen: &mut f64,
    runs: &mut Vec<DrawRun>,
) {
    if let Some((style, bytes)) = current.take() {
        if !bytes.is_empty() {
            let advance = run_advance(&style, &bytes);
            let matrix = compose(base_matrix, &[1.0, 0.0, 0.0, 1.0, *pen, 0.0]);
            runs.push(DrawRun {
                matrix,
                style,
                bytes,
            });
            *pen += advance;
        }
    }
}

fn push_run_bytes(
    current: &mut Option<(RunStyle, Vec<u8>)>,
    style: &RunStyle,
    bytes: &[u8],
    base_matrix: &Matrix,
    pen: &mut f64,
    runs: &mut Vec<DrawRun>,
) {
    if bytes.is_empty() {
        return;
    }
    if let Some((cur_style, _)) = current.as_ref() {
        if cur_style != style {
            flush_current(current, base_matrix, pen, runs);
        }
    }
    match current {
        Some((_, buf)) => buf.extend_from_slice(bytes),
        None => *current = Some((style.clone(), bytes.to_vec())),
    }
}

pub fn replace_in_document(
    doc: &mut Document,
    find_text: &str,
    replacement: &str,
    ignore_case: bool,
    last_only_per_page: bool,
) -> Result<usize, String> {
    if nospace(find_text).is_empty() {
        return Err("no text to find (the Find text is empty)".to_string());
    }

    let page_ids: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    let replacement_bytes = winansi_bytes(replacement);
    let mut total_replaced = 0usize;

    for page_id in page_ids {
        // Owned font info + content, parsed before mutating the doc.
        let fonts: HashMap<Vec<u8>, FontInfo> = match doc.get_page_fonts(page_id) {
            Ok(map) => map
                .iter()
                .map(|(name, dict)| (name.clone(), parse_font(doc, dict)))
                .collect(),
            Err(_) => HashMap::new(),
        };
        let mut content: Content<Vec<Operation>> = match doc.get_and_decode_page_content(page_id)
        {
            Ok(c) => c,
            Err(_) => continue,
        };

        let (tokens, codes) = scan_page(&content, &fonts);
        let mut occurrences: Vec<Vec<usize>> = find_occurrences(&tokens, find_text, ignore_case)
            .into_iter()
            .filter(|occ| occ.iter().any(|&ti| tokens[ti].code.is_some()))
            .collect();
        if occurrences.is_empty() {
            continue;
        }
        if last_only_per_page && occurrences.len() > 1 {
            occurrences = occurrences.split_off(occurrences.len() - 1);
        }

        // Group tokens into lines (the scanner emits a synthetic '\n'
        // token between lines).
        let mut lines: Vec<(usize, usize)> = Vec::new();
        let mut token_line: Vec<Option<usize>> = vec![None; tokens.len()];
        let mut line_start = 0usize;
        for (i, tok) in tokens.iter().enumerate() {
            if tok.ch == '\n' && tok.code.is_none() {
                if line_start < i {
                    let li = lines.len();
                    for slot in token_line.iter_mut().take(i).skip(line_start) {
                        *slot = Some(li);
                    }
                    lines.push((line_start, i));
                }
                line_start = i + 1;
            }
        }
        if line_start < tokens.len() {
            let li = lines.len();
            for slot in token_line.iter_mut().take(tokens.len()).skip(line_start) {
                *slot = Some(li);
            }
            lines.push((line_start, tokens.len()));
        }

        // Occurrences confined to one line are handled by deleting the rest
        // of that line from the match onwards and redrawing it (replacement
        // + the surviving remainder) sequentially from the match origin.
        // That moves the following text along with a longer replacement
        // instead of overlapping it, without shrinking the replacement.
        let mut line_occs: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut cross_occs: Vec<usize> = Vec::new();
        for (oi, occ) in occurrences.iter().enumerate() {
            let (Some(&first_ti), Some(&last_ti)) = (occ.first(), occ.last()) else {
                continue;
            };
            match (token_line.get(first_ti).copied().flatten(), token_line.get(last_ti).copied().flatten()) {
                (Some(l1), Some(l2)) if l1 == l2 => {
                    line_occs.entry(l1).or_default().push(oi);
                }
                _ => cross_occs.push(oi),
            }
        }

        let mut delete: HashSet<usize> = HashSet::new();
        let mut runs: Vec<DrawRun> = Vec::new();

        for (&li, occ_ids) in &line_occs {
            let (line_from, line_to) = lines[li];
            let mut occ_ids = occ_ids.clone();
            occ_ids.sort_by_key(|&oi| occurrences[oi].first().copied().unwrap_or(usize::MAX));

            let Some(&first_oi) = occ_ids.first() else {
                continue;
            };
            let Some(&first_ti) = occurrences[first_oi].first() else {
                continue;
            };
            if first_ti < line_from || first_ti >= line_to {
                continue;
            }
            // Delete every glyph from the first match to the end of the line.
            for tok in &tokens[first_ti..line_to] {
                if let Some(ci) = tok.code {
                    delete.insert(ci);
                }
            }

            let base_matrix = tokens[first_ti].matrix;
            let mut pen = 0.0f64;
            let mut current: Option<(RunStyle, Vec<u8>)> = None;

            let mut cursor = first_ti;
            for &oi in &occ_ids {
                let occ = &occurrences[oi];
                let (Some(&occ_first), Some(&occ_last)) = (occ.first(), occ.last()) else {
                    continue;
                };
                let occ_end = (occ_last + 1).min(line_to);
                if occ_first > cursor {
                    for tok in &tokens[cursor..occ_first] {
                        if tok.removed || tok.ch == '\n' {
                            continue;
                        }
                        let style = token_style(tok, &fonts);
                        push_run_bytes(
                            &mut current,
                            &style,
                            &[winansi_byte(tok.ch)],
                            &base_matrix,
                            &mut pen,
                            &mut runs,
                        );
                    }
                }
                if !replacement_bytes.is_empty() && occ_first < tokens.len() {
                    let style = token_style(&tokens[occ_first], &fonts);
                    push_run_bytes(
                        &mut current,
                        &style,
                        &replacement_bytes,
                        &base_matrix,
                        &mut pen,
                        &mut runs,
                    );
                }
                flush_current(&mut current, &base_matrix, &mut pen, &mut runs);
                cursor = occ_end.max(cursor);
            }
            if cursor < line_to {
                for tok in &tokens[cursor..line_to] {
                    if tok.removed || tok.ch == '\n' {
                        continue;
                    }
                    let style = token_style(tok, &fonts);
                    push_run_bytes(
                        &mut current,
                        &style,
                        &[winansi_byte(tok.ch)],
                        &base_matrix,
                        &mut pen,
                        &mut runs,
                    );
                }
            }
            flush_current(&mut current, &base_matrix, &mut pen, &mut runs);
        }

        // Multi-line matches: keep the old per-match behaviour (delete the
        // matched glyphs, draw the replacement at the first glyph origin).
        for &oi in &cross_occs {
            let occ = &occurrences[oi];
            for &ti in occ {
                if let Some(ci) = tokens[ti].code {
                    delete.insert(ci);
                }
            }
            if !replacement_bytes.is_empty() {
                if let Some(&first_ti) = occ.iter().find(|&&ti| tokens[ti].code.is_some()) {
                    runs.push(DrawRun {
                        matrix: tokens[first_ti].matrix,
                        style: token_style(&tokens[first_ti], &fonts),
                        bytes: replacement_bytes.clone(),
                    });
                }
            }
        }

        total_replaced += occurrences.len();

        apply_deletions(&mut content.operations, &codes, &delete);
        let encoded = Content::encode(&content).map_err(|e| format!("{e}"))?;
        doc.change_page_content(page_id, encoded)
            .map_err(|e| format!("{e}"))?;

        if !runs.is_empty() {
            let mut overlay: Vec<u8> = Vec::new();
            let mut font_cache: HashMap<String, Vec<u8>> = HashMap::new();
            for run in &runs {
                let res_name = match font_cache.get(&run.style.base_font) {
                    Some(name) => name.clone(),
                    None => {
                        let name =
                            ensure_base14_font(doc, page_id, &run.style.base_font)?;
                        font_cache.insert(run.style.base_font.clone(), name.clone());
                        name
                    }
                };
                overlay.extend_from_slice(b"q\n");
                overlay.extend_from_slice(run.style.color.as_bytes());
                overlay.extend_from_slice(b"\n");
                let m = run.matrix;
                overlay.extend_from_slice(
                    format!(
                        "{} {} {} {} {} {} cm\n",
                        fmt_num(m[0]),
                        fmt_num(m[1]),
                        fmt_num(m[2]),
                        fmt_num(m[3]),
                        fmt_num(m[4]),
                        fmt_num(m[5])
                    )
                    .as_bytes(),
                );
                overlay.extend_from_slice(b"BT\n/");
                overlay.extend_from_slice(&res_name);
                overlay.extend_from_slice(
                    format!(" {} Tf\n", fmt_num(run.style.size)).as_bytes(),
                );
                if (run.style.tz - 100.0).abs() > 0.05 {
                    overlay
                        .extend_from_slice(format!("{} Tz\n", fmt_num(run.style.tz)).as_bytes());
                }
                if run.style.rise != 0.0 {
                    overlay.extend_from_slice(
                        format!("{} Ts\n", fmt_num(run.style.rise)).as_bytes(),
                    );
                }
                overlay.push(b'(');
                overlay.extend_from_slice(&escape_literal(&run.bytes));
                overlay.extend_from_slice(b") Tj\nET\nQ\n");
            }
            if !overlay.is_empty() {
                doc.add_page_contents(page_id, overlay)
                    .map_err(|e| format!("{e}"))?;
            }
        }
    }
    Ok(total_replaced)
}

pub fn replace_text_impl(
    input_path: &Path,
    output_path: &Path,
    find_text: &str,
    replacement: &str,
    ignore_case: bool,
    last_only_per_page: bool,
) -> Result<usize, String> {
    let mut doc = load_document(input_path)?;
    let count = replace_in_document(
        &mut doc,
        find_text,
        replacement,
        ignore_case,
        last_only_per_page,
    )?;
    save_document_via_temp(&mut doc, output_path)?;
    Ok(count)
}

/// Replace occurrences of `find_text` with `replacement`. See
/// `replace_in_document` for the full description.
pub fn replace_text(
    input_path: &Path,
    output_path: &Path,
    find_text: &str,
    replacement: &str,
    ignore_case: bool,
    last_only_per_page: bool,
) -> Result<usize, String> {
    replace_text_impl(
        input_path,
        output_path,
        find_text,
        replacement,
        ignore_case,
        last_only_per_page,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ligatures_expand() {
        assert_eq!(expand_ligatures("ﬁle"), "file");
        assert_eq!(expand_ligatures("oﬃce"), "office");
    }

    #[test]
    fn builtin_fonts() {
        assert_eq!(builtin_font_name("Calibri"), "Helvetica");
        assert_eq!(builtin_font_name("Calibri-Bold"), "Helvetica-Bold");
        assert_eq!(builtin_font_name("TimesNewRomanPS-ItalicMT"), "Times-Italic");
        assert_eq!(builtin_font_name("CourierNewPS-BoldMT"), "Courier-Bold");
        assert_eq!(builtin_font_name("Arial-BoldItalic"), "Helvetica-BoldOblique");
    }

    #[test]
    fn winansi() {
        assert_eq!(winansi_bytes("Hello €“x”"), {
            let mut v = b"Hello ".to_vec();
            v.extend_from_slice(&[0x80, 0x93, b'x', 0x94]);
            v
        });
        assert_eq!(winansi_char(0xE9), 'é');
    }

    #[test]
    fn cmap_parse() {
        let cmap = b"/CIDInit /ProcSet findresource begin\n\
            1 begincodespacerange\n<00> <FF>\nendcodespacerange\n\
            2 beginbfchar\n<41> <0394>\n<42> <00660069>\nendbfchar\n\
            1 beginbfrange\n<43> <45> <0041>\nendbfrange\n";
        let (map, len) = parse_tounicode(cmap);
        assert_eq!(len, Some(1));
        assert_eq!(map.get(&0x41).map(|s| s.as_str()), Some("\u{394}"));
        assert_eq!(map.get(&0x42).map(|s| s.as_str()), Some("fi"));
        assert_eq!(map.get(&0x43).map(|s| s.as_str()), Some("A"));
        assert_eq!(map.get(&0x44).map(|s| s.as_str()), Some("B"));
        assert_eq!(map.get(&0x45).map(|s| s.as_str()), Some("C"));
    }

    fn tok(ch: char, code: Option<usize>) -> Token {
        Token {
            ch,
            code,
            removed: false,
            x: 0.0,
            y: 0.0,
            eff_size: 12.0,
            font_size: 12.0,
            tz: 100.0,
            rise: 0.0,
            matrix: IDENTITY,
            color: "0 g".into(),
            font_res: None,
        }
    }

    #[test]
    fn occurrences_basic() {
        // "Hello   world\nHello wo-" + "rld" (hyphen token removed by
        // the scanner normally; simulate by removed flag).
        let mut toks: Vec<Token> = Vec::new();
        let mut code = 0usize;
        for ch in "Hello world Hello ".chars() {
            toks.push(tok(ch, Some(code)));
            code += 1;
        }
        toks.push(tok('-', Some(code)));
        code += 1;
        for ch in "world".chars() {
            toks.push(tok(ch, Some(code)));
            code += 1;
        }
        toks[17].removed = true; // the hyphen
        let occ = find_occurrences(&toks, "Hello world", false);
        assert_eq!(occ.len(), 2);
        let occ2 = find_occurrences(&toks, "hello world", true);
        assert_eq!(occ2.len(), 2);
        let occ3 = find_occurrences(&toks, "Hello world world", false);
        assert_eq!(occ3.len(), 1);
    }
}
