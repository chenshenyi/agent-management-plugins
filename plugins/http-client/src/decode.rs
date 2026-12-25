//! 回應的內容變成看得懂的幾行字：解壓縮、字元集、依格式排版。都是別人給的資料，讀多少、疊幾層都有上限。

use std::fmt::Write as _;
use std::io::{self, BufRead as _, BufReader, Read};

/// 解開的內容最多看多少（呼叫端讀到這裡就停，壓縮炸彈也只解這麼多）
pub const READ: usize = 64 * 1024;
/// zstd 的視窗上限：別人給的數字，照單全收會吃光記憶體
const WINDOW: u64 = 8 * 1024 * 1024;
/// 分頁上最多顯示幾個字、幾行
pub const SHOWN_CHARS: usize = 1500;
pub const SHOWN_LINES: usize = 30;
/// 十六進位最多看幾個位元組
const DUMPED: usize = 128;
const DEPTH: u32 = 32;

pub type Stream = Box<dyn Read>;

/// 照 `Content-Encoding` 一層一層解開；不認得的回傳它的名稱
pub fn decompress(encodings: &str, mut inner: Stream) -> Result<Stream, String> {
    let layers: Vec<String> = encodings
        .split(',')
        .map(|one| one.trim().to_ascii_lowercase())
        .filter(|one| !one.is_empty() && one != "identity")
        .collect();
    if layers.len() > 3 {
        return Err(encodings.to_owned());
    }
    for name in layers.into_iter().rev() {
        inner = match name.as_str() {
            "gzip" | "x-gzip" => Box::new(flate2::read::MultiGzDecoder::new(inner)),
            "deflate" => {
                // 規格是 zlib，有些伺服器給沒有外層的
                let mut buffered = BufReader::new(inner);
                let zlib = matches!(buffered.fill_buf(), Ok([first, second, ..])
                    if first & 0x0f == 8 && (u16::from(*first) * 256 + u16::from(*second)) % 31 == 0);
                if zlib {
                    Box::new(flate2::bufread::ZlibDecoder::new(buffered))
                } else {
                    Box::new(flate2::bufread::DeflateDecoder::new(buffered))
                }
            }
            "br" => Box::new(brotli_decompressor::Decompressor::new(inner, 4096)),
            "zstd" => Box::new(
                ruzstd::decoding::StreamingDecoder::new_with_max_window_size(inner, WINDOW)
                    .map_err(|_error| name.clone())?,
            ),
            _ => return Err(name),
        };
    }
    Ok(inner)
}

/// 讀到上限為止；第二個是有沒有讀完
pub fn read_limited(reader: &mut dyn Read) -> (Vec<u8>, Option<io::Error>, bool) {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return (bytes, None, true),
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted && error.get_ref().is_none() => {}
            Err(error) => return (bytes, Some(error), false),
        }
        if bytes.len() > READ {
            bytes.truncate(READ);
            return (bytes, None, false);
        }
    }
}

/// 留開頭；第二個是有沒有截掉
pub fn head(text: &str) -> (String, bool) {
    let mut shown: String = text.split_inclusive('\n').take(SHOWN_LINES).collect();
    if let Some((end, _)) = shown.char_indices().nth(SHOWN_CHARS) {
        shown.truncate(end);
    }
    let cut = shown.len() < text.len();
    (shown.trim_end().to_owned(), cut)
}

/// 留結尾（串流看最新的）
pub fn tail(text: &str) -> (String, bool) {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut shown = lines[lines.len().saturating_sub(SHOWN_LINES)..].join("\n");
    let extra = shown.chars().count().saturating_sub(SHOWN_CHARS);
    if let Some((start, _)) = shown.char_indices().nth(extra) {
        shown.drain(..start);
    }
    let cut = shown.len() < text.len();
    (shown, cut)
}

/// 二進位格式解出來的樹
enum Node {
    Value(String),
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
}

impl Node {
    fn write(&self, depth: usize, out: &mut String) {
        let (open, close, all): (char, char, Vec<(Option<&str>, &Self)>) = match self {
            Self::Value(one) => return out.push_str(one),
            Self::List(all) => ('[', ']', all.iter().map(|one| (None, one)).collect()),
            Self::Map(all) => (
                '{',
                '}',
                all.iter()
                    .map(|(name, one)| (Some(name.as_str()), one))
                    .collect(),
            ),
        };
        out.push(open);
        for (name, one) in &all {
            // 夠長就停：後面反正看不到
            if out.len() > SHOWN_CHARS * 4 {
                break;
            }
            let _ = write!(out, "\n{}", "  ".repeat(depth + 1));
            if let Some(name) = name {
                let _ = write!(out, "{name}: ");
            }
            one.write(depth + 1, out);
        }
        if !all.is_empty() {
            let _ = write!(out, "\n{}", "  ".repeat(depth));
        }
        out.push(close);
    }

    fn text(&self) -> String {
        let mut out = String::new();
        self.write(0, &mut out);
        out
    }
}

fn hex(bytes: &[u8]) -> String {
    let shown: String = bytes
        .iter()
        .take(32)
        .map(|one| format!("{one:02x}"))
        .collect();
    let more = if bytes.len() > 32 { "…" } else { "" };
    format!("h'{shown}{more}' ({} bytes)", bytes.len())
}

fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

fn msgpack(value: &rmpv::Value, depth: u32) -> Node {
    use rmpv::Value as Pack;
    if depth > DEPTH {
        return Node::Value("…".to_owned());
    }
    match value {
        Pack::Binary(one) => Node::Value(hex(one)),
        Pack::Ext(kind, one) => Node::Value(format!("ext({kind}) {}", hex(one))),
        Pack::Array(all) => Node::List(all.iter().map(|one| msgpack(one, depth + 1)).collect()),
        Pack::Map(all) => Node::Map(
            all.iter()
                .map(|(name, one)| (msgpack(name, depth + 1).text(), msgpack(one, depth + 1)))
                .collect(),
        ),
        other => Node::Value(other.to_string()),
    }
}

fn cbor(value: &ciborium::Value, depth: u32) -> Node {
    use ciborium::Value as Cbor;
    if depth > DEPTH {
        return Node::Value("…".to_owned());
    }
    match value {
        Cbor::Integer(one) => Node::Value(i128::from(*one).to_string()),
        Cbor::Float(one) => Node::Value(one.to_string()),
        Cbor::Text(one) => Node::Value(quoted(one)),
        Cbor::Bytes(one) => Node::Value(hex(one)),
        Cbor::Bool(one) => Node::Value(one.to_string()),
        Cbor::Null => Node::Value("null".to_owned()),
        Cbor::Tag(tag, one) => Node::Map(vec![(format!("tag({tag})"), cbor(one, depth + 1))]),
        Cbor::Array(all) => Node::List(all.iter().map(|one| cbor(one, depth + 1)).collect()),
        Cbor::Map(all) => Node::Map(
            all.iter()
                .map(|(name, one)| (cbor(name, depth + 1).text(), cbor(one, depth + 1)))
                .collect(),
        ),
        _ => Node::Value("?".to_owned()),
    }
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&first, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(first & 0x7f) << shift;
        if first < 0x80 {
            return Some(value);
        }
    }
    None
}

/// 沒有 `.proto` 只能猜：欄位編號與線上型別
fn protobuf(mut bytes: &[u8], depth: u32) -> Option<Node> {
    let mut fields = Vec::new();
    while !bytes.is_empty() {
        let key = varint(&mut bytes)?;
        let number = key >> 3;
        if number == 0 {
            return None;
        }
        let value = match key & 7 {
            0 => Node::Value(varint(&mut bytes)?.to_string()),
            wire @ (1 | 5) => {
                let size = if wire == 1 { 8 } else { 4 };
                let (one, rest) = bytes.split_at_checked(size)?;
                bytes = rest;
                let mut wide = [0; 8];
                wide[..size].copy_from_slice(one);
                Node::Value(format!("fixed{} {}", size * 8, u64::from_le_bytes(wide)))
            }
            2 => {
                let length = usize::try_from(varint(&mut bytes)?).ok()?;
                let (one, rest) = bytes.split_at_checked(length)?;
                bytes = rest;
                let printable = std::str::from_utf8(one).ok().filter(|text| {
                    !text
                        .chars()
                        .any(|one| one.is_control() && !one.is_whitespace())
                });
                match printable {
                    Some(text) => Node::Value(quoted(text)),
                    None => (depth < DEPTH)
                        .then(|| protobuf(one, depth + 1))
                        .flatten()
                        .unwrap_or_else(|| Node::Value(hex(one))),
                }
            }
            _ => return None,
        };
        fields.push((number.to_string(), value));
    }
    Some(Node::Map(fields))
}

fn dump(bytes: &[u8]) -> String {
    bytes
        .chunks(8)
        .take(DUMPED / 8)
        .enumerate()
        .map(|(line, chunk)| {
            let digits: String = chunk.iter().map(|one| format!("{one:02x} ")).collect();
            let letters: String = chunk
                .iter()
                .map(|&one| {
                    if one.is_ascii_graphic() {
                        char::from(one)
                    } else {
                        '.'
                    }
                })
                .collect();
            format!("{:04x}  {digits:<24} {letters}", line * 8)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn image(bytes: &[u8]) -> Option<String> {
    let big = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let little = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(format!("PNG {}×{}", big(16)?, big(20)?))
    } else if bytes.starts_with(b"GIF8") {
        Some(format!("GIF {}×{}", little(6)?, little(8)?))
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("JPEG".to_owned())
    } else {
        None
    }
}

/// 一個標籤到哪裡結束（引號裡的 `>` 不算）
fn tag_end(text: &str) -> Option<usize> {
    if text.starts_with("<!--") {
        return text.find("-->").map(|at| at + 3);
    }
    let mut quote = None;
    for (at, letter) in text.char_indices() {
        match (quote, letter) {
            (None, '"' | '\'') => quote = Some(letter),
            (None, '>') => return Some(at + 1),
            (Some(open), _) if letter == open => quote = None,
            _ => {}
        }
    }
    None
}

/// XML 排版。只動標籤之間的空白；混著文字與標籤、CDATA 之類改了會變意思的，回傳 `None` 照原文顯示
fn indent_xml(text: &str) -> Option<String> {
    if text.contains("<![CDATA[") || text.contains("xml:space") || text.contains("<!DOCTYPE") {
        return None;
    }
    let mut tokens = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let end = if rest.starts_with('<') {
            tag_end(rest)?
        } else {
            rest.find('<').unwrap_or(rest.len())
        };
        let (token, after) = rest.split_at(end);
        if !token.trim().is_empty() {
            tokens.push(token);
        }
        rest = after;
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        if !token.starts_with('<') || depth > 64 {
            return None;
        }
        let indent = "  ".repeat(depth);
        if token.starts_with("</") {
            depth = depth.checked_sub(1)?;
            out.push(format!("{}{token}", "  ".repeat(depth)));
        } else if token.starts_with("<?") || token.starts_with("<!") || token.ends_with("/>") {
            out.push(format!("{indent}{token}"));
        } else if let Some(inside) = tokens.next_if(|one| !one.starts_with('<')) {
            // 只有文字的元素放同一行
            let close = tokens.next_if(|one| one.starts_with("</"))?;
            out.push(format!("{indent}{token}{inside}{close}"));
        } else if let Some(close) = tokens.next_if(|one| one.starts_with("</")) {
            out.push(format!("{indent}{token}{close}"));
        } else {
            out.push(format!("{indent}{token}"));
            depth += 1;
        }
    }
    Some(out.join("\n"))
}

fn unescape_form(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        let code = (first == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|two| std::str::from_utf8(two).ok())
            .and_then(|two| u8::from_str_radix(two, 16).ok());
        if let Some(code) = code {
            bytes.push(code);
            rest = &after[2..];
        } else {
            bytes.push(if first == b'+' { b' ' } else { first });
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 看起來不是文字
fn is_binary(bytes: &[u8], cut: bool) -> bool {
    bytes.contains(&0)
        || match std::str::from_utf8(bytes) {
            Ok(_) => false,
            // 截在一個字中間的不算
            Err(error) => error.error_len().is_some() || !cut,
        }
}

/// 回傳（看出是什麼格式，顯示的字）。`cut` 是內容沒讀完
pub fn render(content_type: &str, bytes: &[u8], cut: bool) -> (String, String) {
    let lower = content_type.to_ascii_lowercase();
    let mut parts = lower.split(';').map(str::trim);
    let mime = parts.next().unwrap_or_default();
    let charset = parts
        .find_map(|one| one.strip_prefix("charset="))
        .map(|one| one.trim_matches('"'));
    let binary = |format: &str, node: Option<Node>| match node {
        Some(node) => (format.to_owned(), node.text()),
        None => (format!("{format}?"), dump(bytes)),
    };
    if mime.contains("msgpack") {
        let value = rmpv::decode::read_value_with_max_depth(&mut &bytes[..], 64).ok();
        return binary("MessagePack", value.map(|one| msgpack(&one, 0)));
    }
    if mime.ends_with("/cbor") || mime.ends_with("+cbor") {
        let value: Option<ciborium::Value> =
            ciborium::de::from_reader_with_recursion_limit(bytes, 64).ok();
        return binary("CBOR", value.map(|one| cbor(&one, 0)));
    }
    if mime.contains("protobuf") {
        return binary("Protobuf (no schema)", protobuf(bytes, 0));
    }
    // 檔案本身是壓縮檔（不是傳輸時壓的）：解開看裡面
    let packed = match mime {
        "application/gzip" | "application/x-gzip" => Some("gzip"),
        "application/zstd" => Some("zstd"),
        _ => None,
    };
    if let Some(packed) = packed
        && let Ok(mut reader) = decompress(packed, Box::new(io::Cursor::new(bytes.to_vec())))
    {
        let (inside, problem, whole) = read_limited(&mut reader);
        if problem.is_none() || !inside.is_empty() {
            let (format, text) = render("", &inside, !whole);
            return (format!("{packed} {format}").trim_end().to_owned(), text);
        }
    }
    let known = charset.and_then(|one| encoding_rs::Encoding::for_label(one.as_bytes()));
    let texty = mime.starts_with("text/") || mime.ends_with("json") || mime.ends_with("xml");
    let has_bom = bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]);
    if known.is_none() && !has_bom && !texty {
        if let Some(found) = image(bytes) {
            return (found, String::new());
        }
        if is_binary(bytes, cut) {
            return ("binary".to_owned(), dump(bytes));
        }
    }
    let (text, used, _) = known.unwrap_or(encoding_rs::UTF_8).decode(bytes);
    let label = if used == encoding_rs::UTF_8 {
        ""
    } else {
        used.name()
    };
    let text = text.into_owned();
    if mime.contains("x-www-form-urlencoded") {
        let pairs: Vec<String> = text
            .split('&')
            .map(|pair| {
                pair.split_once('=').map_or_else(
                    || unescape_form(pair),
                    |(name, value)| format!("{} = {}", unescape_form(name), unescape_form(value)),
                )
            })
            .collect();
        return ("form".to_owned(), pairs.join("\n"));
    }
    if !cut
        && (mime.ends_with("xml") || mime.ends_with("+xml"))
        && let Some(pretty) = indent_xml(&text)
    {
        return (label.to_owned(), pretty);
    }
    // 整份讀完的 JSON 排版過比較看得懂（NDJSON 解不出來，照原文）
    let pretty = (!cut)
        .then(|| serde_json::from_str::<serde_json::Value>(&text).ok())
        .flatten()
        .filter(|value| value.is_object() || value.is_array())
        .and_then(|value| serde_json::to_string_pretty(&value).ok());
    (label.to_owned(), pretty.unwrap_or(text))
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read as _, Write as _};

    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};

    use super::{READ, decompress, head, read_limited, render, tail};

    fn unpack(encoding: &str, bytes: Vec<u8>) -> Vec<u8> {
        let mut out = Vec::new();
        decompress(encoding, Box::new(io::Cursor::new(bytes)))
            .unwrap()
            .read_to_end(&mut out)
            .unwrap();
        out
    }

    #[test]
    fn every_compression_opens() {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(b"hello").unwrap();
        let gzip = gzip.finish().unwrap();
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(b"hello").unwrap();
        let mut raw = DeflateEncoder::new(Vec::new(), Compression::default());
        raw.write_all(b"hello").unwrap();
        let mut twice = ZlibEncoder::new(Vec::new(), Compression::default());
        twice.write_all(&gzip).unwrap();
        assert_eq!(unpack("gzip", gzip.clone()), b"hello");
        assert_eq!(unpack("deflate", zlib.finish().unwrap()), b"hello");
        assert_eq!(unpack("deflate", raw.finish().unwrap()), b"hello");
        assert_eq!(unpack("gzip, deflate", twice.finish().unwrap()), b"hello");
        // `echo -n hello | brotli`、`zstd`
        assert_eq!(
            unpack(
                "br",
                vec![0x0b, 0x02, 0x80, b'h', b'e', b'l', b'l', b'o', 0x03]
            ),
            b"hello"
        );
        let zstd = vec![
            0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x05, 0x29, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o',
        ];
        assert_eq!(unpack("zstd", zstd), b"hello");
        assert!(
            matches!(decompress("compress", Box::new(io::empty())), Err(name) if name == "compress")
        );
        assert_eq!(
            render("application/gzip", &gzip, false),
            ("gzip".to_owned(), "hello".to_owned())
        );
    }

    #[test]
    fn bombs_and_broken_data_stop() {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&vec![0; 20 * READ]).unwrap();
        let mut reader =
            decompress("gzip", Box::new(io::Cursor::new(gzip.finish().unwrap()))).unwrap();
        let (bytes, problem, whole) = read_limited(&mut reader);
        assert!(bytes.len() == READ && problem.is_none() && !whole);
        let mut reader =
            decompress("gzip", Box::new(io::Cursor::new(b"not gzip".to_vec()))).unwrap();
        assert!(read_limited(&mut reader).1.is_some());
    }

    #[test]
    fn formats() {
        let shown = |kind: &str, bytes: &[u8]| render(kind, bytes, false).1;
        assert_eq!(
            shown(
                "application/msgpack",
                &[0x81, 0xa1, b'a', 0x92, 1, 0xc4, 1, 255]
            ),
            "{\n  \"a\": [\n    1\n    h'ff' (1 bytes)\n  ]\n}"
        );
        assert_eq!(
            shown("application/cbor", &[0xa1, 0x61, b'a', 1]),
            "{\n  \"a\": 1\n}"
        );
        assert_eq!(
            shown(
                "application/x-protobuf",
                &[
                    0x08, 0x96, 0x01, 0x12, 0x02, b'h', b'i', 0x1a, 0x02, 0x08, 0x01
                ]
            ),
            "{\n  1: 150\n  2: \"hi\"\n  3: {\n    1: 1\n  }\n}"
        );
        assert!(
            render("application/msgpack", &[0x81], false)
                .0
                .ends_with('?')
        );
        assert_eq!(
            shown("application/xml", b"<a x=\">\"><b> t </b><c/></a>"),
            "<a x=\">\">\n  <b> t </b>\n  <c/>\n</a>"
        );
        assert_eq!(
            shown("text/xml", b"<a>mixed <b>x</b></a>"),
            "<a>mixed <b>x</b></a>"
        );
        assert_eq!(
            shown("application/x-www-form-urlencoded", b"a=1+2&b=%E4%B8%AD"),
            "a = 1 2\nb = 中"
        );
        assert_eq!(
            render("text/plain; charset=big5", &[0xa4, 0xa4], false),
            ("Big5".to_owned(), "中".to_owned())
        );
        assert_eq!(
            render("text/plain", &[0xff, 0xfe, b'h', 0, b'i', 0], false).1,
            "hi"
        );
        assert_eq!(
            render(
                "image/png",
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x03\0\0\0\x02",
                false
            )
            .0,
            "PNG 3×2"
        );
        assert!(
            render("application/octet-stream", &[0, 1, 2], false)
                .1
                .starts_with("0000  00 01 02")
        );
        // 排版不能改掉順序與數值
        let sent = br#"{"b":123456789012345678901234567890,"a":1.10}"#;
        assert_eq!(
            shown("application/json", sent),
            "{\n  \"b\": 123456789012345678901234567890,\n  \"a\": 1.10\n}"
        );
        assert_eq!(head(&"行\n".repeat(100)).0.lines().count(), 30);
        assert_eq!(tail("1\n2\n3").0, "1\n2\n3");
        assert!(tail(&"x\n".repeat(100)).1);
    }
}
