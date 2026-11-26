//! The FBX node tree, read from binary (any 7.x version) or ASCII files.
use std::borrow::Cow;

const BINARY_MAGIC: &[u8] = b"Kaydara FBX Binary  \0";
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub(crate) enum Prop {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Raw(Vec<u8>),
    Bools(Vec<bool>),
    I32s(Vec<i32>),
    I64s(Vec<i64>),
    F32s(Vec<f32>),
    F64s(Vec<f64>),
}

impl Prop {
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Bool(v) => Some(v as i64 as f64),
            Self::Int(v) => Some(v as f64),
            Self::Float(v) => Some(v),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Bool(v) => Some(v as i64),
            Self::Int(v) => Some(v),
            Self::Float(v) if v.fract() == 0. => Some(v as i64),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn f64s(&self) -> Option<Cow<'_, [f64]>> {
        Some(match self {
            Self::F64s(v) => Cow::Borrowed(v),
            Self::F32s(v) => Cow::Owned(v.iter().map(|&x| x as f64).collect()),
            Self::I32s(v) => Cow::Owned(v.iter().map(|&x| x as f64).collect()),
            Self::I64s(v) => Cow::Owned(v.iter().map(|&x| x as f64).collect()),
            _ => return None,
        })
    }
    pub fn i32s(&self) -> Option<Cow<'_, [i32]>> {
        Some(match self {
            Self::I32s(v) => Cow::Borrowed(v),
            Self::I64s(v) => Cow::Owned(
                v.iter()
                    .map(|&x| x.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
                    .collect(),
            ),
            Self::F64s(v) => Cow::Owned(v.iter().map(|&x| x as i32).collect()),
            Self::F32s(v) => Cow::Owned(v.iter().map(|&x| x as i32).collect()),
            Self::Bools(v) => Cow::Owned(v.iter().map(|&x| x as i32).collect()),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Node {
    pub name: String,
    pub props: Vec<Prop>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }
    pub fn prop(&self, index: usize) -> Option<&Prop> {
        self.props.get(index)
    }
    /// First property of a named child, the usual way FBX stores a field.
    pub fn field(&self, name: &str) -> Option<&Prop> {
        self.child(name)?.props.first()
    }
    pub fn text(&self, name: &str) -> Option<&str> {
        self.field(name)?.as_str()
    }
}

/// A whole file: its version (for example 7400) and top-level nodes.
pub(crate) struct Tree {
    pub version: u32,
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn node(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.name == name)
    }
}

pub(crate) fn parse(data: &[u8]) -> Result<Tree, String> {
    if data.starts_with(BINARY_MAGIC) {
        return Binary::parse(data);
    }
    if data.starts_with(b"Kaydara FBX Binary") {
        return Err("The FBX file is damaged (its binary header is invalid)".into());
    }
    let text = String::from_utf8_lossy(data);
    if text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with(';')
        || text.contains("FBXHeaderExtension")
    {
        return Ascii::parse(&text);
    }
    Err("Not an FBX file".into())
}

struct Binary<'a> {
    data: &'a [u8],
    pos: usize,
    wide: bool,
}

impl<'a> Binary<'a> {
    fn parse(data: &'a [u8]) -> Result<Tree, String> {
        let version = u32::from_le_bytes(
            data.get(23..27)
                .ok_or("Truncated FBX header")?
                .try_into()
                .unwrap(),
        );
        let mut reader = Binary {
            data,
            pos: 27,
            wide: version >= 7500,
        };
        let mut nodes = Vec::new();
        while reader.pos < data.len() {
            match reader.node(0)? {
                Some(node) => nodes.push(node),
                None => break,
            }
        }
        Ok(Tree { version, nodes })
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&end| end <= self.data.len());
        let end = end.ok_or("Truncated FBX file")?;
        let bytes = &self.data[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn offset(&mut self) -> Result<usize, String> {
        let value = if self.wide {
            self.u64()?
        } else {
            self.u32()? as u64
        };
        usize::try_from(value).map_err(|_| "FBX offset out of range".into())
    }

    fn node(&mut self, depth: usize) -> Result<Option<Node>, String> {
        if depth > MAX_DEPTH {
            return Err("FBX nodes are nested too deeply".into());
        }
        let end = self.offset()?;
        let count = self.offset()?;
        let length = self.offset()?;
        let name_length = self.u8()? as usize;
        if end == 0 && count == 0 && length == 0 && name_length == 0 {
            return Ok(None);
        }
        if end > self.data.len() || end < self.pos {
            return Err("Invalid FBX node offset".into());
        }
        let name = String::from_utf8_lossy(self.take(name_length)?).into_owned();
        let props_end = self
            .pos
            .checked_add(length)
            .filter(|&e| e <= end)
            .ok_or("Invalid FBX property list")?;
        let mut props = Vec::with_capacity(count.min(64));
        for _ in 0..count {
            props.push(self.prop()?);
        }
        if self.pos != props_end {
            return Err(format!("Malformed properties in FBX node {name}"));
        }
        let mut children = Vec::new();
        let sentinel = if self.wide { 25 } else { 13 };
        while self.pos < end {
            if end - self.pos == sentinel && self.data[self.pos..end].iter().all(|&b| b == 0) {
                break;
            }
            match self.node(depth + 1)? {
                Some(child) => children.push(child),
                None => break,
            }
        }
        self.pos = end;
        Ok(Some(Node {
            name,
            props,
            children,
        }))
    }

    fn prop(&mut self) -> Result<Prop, String> {
        let kind = self.u8()?;
        Ok(match kind {
            b'C' => Prop::Bool(self.u8()? != 0),
            b'Y' => Prop::Int(i16::from_le_bytes(self.take(2)?.try_into().unwrap()) as i64),
            b'I' => Prop::Int(self.u32()? as i32 as i64),
            b'L' => Prop::Int(self.u64()? as i64),
            b'F' => Prop::Float(f32::from_bits(self.u32()?) as f64),
            b'D' => Prop::Float(f64::from_bits(self.u64()?)),
            b'S' | b'R' => {
                let length = self.u32()? as usize;
                let bytes = self.take(length)?;
                if kind == b'S' {
                    Prop::Str(String::from_utf8_lossy(bytes).into_owned())
                } else {
                    Prop::Raw(bytes.to_vec())
                }
            }
            // 'c' is a byte array some exporters write in place of 'b'.
            b'f' | b'd' | b'l' | b'i' | b'b' | b'c' => {
                let count = self.u32()? as usize;
                let encoding = self.u32()?;
                let stored = self.u32()? as usize;
                let size = match kind {
                    b'd' | b'l' => 8,
                    b'f' | b'i' => 4,
                    _ => 1,
                };
                let expected = count.checked_mul(size).ok_or("FBX array too large")?;
                let raw = self.take(stored)?;
                let bytes: Cow<[u8]> = match encoding {
                    0 => Cow::Borrowed(raw),
                    1 => Cow::Owned(
                        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(raw, expected)
                            .map_err(|_| "Corrupt compressed FBX array")?,
                    ),
                    _ => return Err("Unknown FBX array encoding".into()),
                };
                if bytes.len() != expected {
                    return Err("FBX array length mismatch".into());
                }
                let chunks = |n| bytes.chunks_exact(n);
                match kind {
                    b'f' => Prop::F32s(
                        chunks(4)
                            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
                            .collect(),
                    ),
                    b'd' => Prop::F64s(
                        chunks(8)
                            .map(|c| f64::from_le_bytes(c.try_into().unwrap()))
                            .collect(),
                    ),
                    b'i' => Prop::I32s(
                        chunks(4)
                            .map(|c| i32::from_le_bytes(c.try_into().unwrap()))
                            .collect(),
                    ),
                    b'l' => Prop::I64s(
                        chunks(8)
                            .map(|c| i64::from_le_bytes(c.try_into().unwrap()))
                            .collect(),
                    ),
                    _ => Prop::Bools(bytes.iter().map(|&b| b != 0).collect()),
                }
            }
            other => return Err(format!("Unknown FBX property type {:?}", other as char)),
        })
    }
}

struct Ascii<'a> {
    s: &'a [u8],
    pos: usize,
}

enum Value {
    Prop(Prop),
    ArrayLength,
}

impl<'a> Ascii<'a> {
    fn parse(text: &str) -> Result<Tree, String> {
        let mut reader = Ascii {
            s: text.as_bytes(),
            pos: 0,
        };
        let nodes = reader.children(0, true)?;
        let tree = Tree { version: 0, nodes };
        let version = tree
            .node("FBXHeaderExtension")
            .and_then(|h| h.field("FBXVersion"))
            .and_then(Prop::as_i64)
            .or_else(|| {
                // "; FBX 7.4.0 project file"
                let header = text.lines().next()?.split_whitespace().nth(2)?;
                let digits: String = header.chars().filter(char::is_ascii_digit).collect();
                digits.get(..3)?.parse::<i64>().ok().map(|v| v * 10)
            })
            .unwrap_or(0) as u32;
        Ok(Tree { version, ..tree })
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn skip(&mut self, newlines: bool) {
        while let Some(c) = self.peek() {
            match c {
                b';' => {
                    while self.peek().is_some_and(|c| c != b'\n') {
                        self.pos += 1;
                    }
                }
                b'\n' if !newlines => return,
                c if c.is_ascii_whitespace() => self.pos += 1,
                _ => return,
            }
        }
    }

    fn children(&mut self, depth: usize, top: bool) -> Result<Vec<Node>, String> {
        if depth > MAX_DEPTH {
            return Err("FBX nodes are nested too deeply".into());
        }
        let mut nodes = Vec::new();
        loop {
            self.skip(true);
            match self.peek() {
                None if top => return Ok(nodes),
                None => return Err("Unterminated block in FBX file".into()),
                Some(b'}') if !top => {
                    self.pos += 1;
                    return Ok(nodes);
                }
                Some(b'}') => return Err("Unexpected } in FBX file".into()),
                Some(_) => nodes.push(self.node(depth)?),
            }
        }
    }

    fn node(&mut self, depth: usize) -> Result<Node, String> {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c != b':' && c != b'\n' && c != b'{' && c != b'}')
        {
            self.pos += 1;
        }
        if self.peek() != Some(b':') {
            let line = self.s[..start].iter().filter(|&&c| c == b'\n').count() + 1;
            return Err(format!("Expected a property name at FBX line {line}"));
        }
        let name = String::from_utf8_lossy(&self.s[start..self.pos])
            .trim()
            .to_owned();
        self.pos += 1;
        let mut node = Node {
            name,
            ..Default::default()
        };
        let mut array = false;
        loop {
            self.skip(false);
            match self.peek() {
                None | Some(b'\n') | Some(b'}') => break,
                Some(b'{') => {
                    self.pos += 1;
                    node.children = self.children(depth + 1, false)?;
                    break;
                }
                Some(b',') => {
                    self.pos += 1;
                    self.skip(true);
                }
                Some(_) => match self.value()? {
                    Value::Prop(prop) => node.props.push(prop),
                    Value::ArrayLength => array = true,
                },
            }
        }
        // `Vertices: *24 { a: 0,1,… }` becomes one array property.
        if array && let Some(values) = node.children.iter().position(|c| c.name == "a") {
            let values = node.children.remove(values).props;
            let ints: Option<Vec<i64>> = values
                .iter()
                .map(|p| match p {
                    Prop::Int(v) => Some(*v),
                    _ => None,
                })
                .collect();
            node.props.push(match ints {
                Some(ints) => Prop::I64s(ints),
                None => Prop::F64s(values.iter().filter_map(Prop::as_f64).collect()),
            });
        }
        Ok(node)
    }

    fn value(&mut self) -> Result<Value, String> {
        let start = self.pos;
        match self.peek() {
            Some(b'"') => {
                self.pos += 1;
                let begin = self.pos;
                while self.peek().is_some_and(|c| c != b'"') {
                    self.pos += 1;
                }
                let text =
                    String::from_utf8_lossy(&self.s[begin..self.pos]).replace("&quot;", "\"");
                self.pos = (self.pos + 1).min(self.s.len());
                Ok(Value::Prop(Prop::Str(text)))
            }
            Some(b'*') => {
                self.pos += 1;
                self.word();
                Ok(Value::ArrayLength)
            }
            _ => {
                let word = self.word();
                if word.is_empty() {
                    let line = self.s[..start].iter().filter(|&&c| c == b'\n').count() + 1;
                    return Err(format!("Unexpected character at FBX line {line}"));
                }
                if let Ok(v) = word.parse::<i64>() {
                    Ok(Value::Prop(Prop::Int(v)))
                } else if let Ok(v) = word.parse::<f64>() {
                    Ok(Value::Prop(Prop::Float(v)))
                } else {
                    Ok(Value::Prop(Prop::Str(word.to_owned())))
                }
            }
        }
    }

    fn word(&mut self) -> &'a str {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| !c.is_ascii_whitespace() && !matches!(c, b',' | b'{' | b'}' | b';'))
        {
            self.pos += 1;
        }
        std::str::from_utf8(&self.s[start..self.pos]).unwrap_or("")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Minimal binary FBX writer for tests; `compress` zlib-encodes arrays.
    pub(crate) fn write_binary(nodes: &[Node], version: u32, compress: bool) -> Vec<u8> {
        let wide = version >= 7500;
        let mut out = BINARY_MAGIC.to_vec();
        out.extend([0x1a, 0]);
        out.extend(version.to_le_bytes());
        fn offset(out: &mut Vec<u8>, value: usize, wide: bool) {
            if wide {
                out.extend((value as u64).to_le_bytes());
            } else {
                out.extend((value as u32).to_le_bytes());
            }
        }
        fn array(out: &mut Vec<u8>, kind: u8, count: usize, bytes: Vec<u8>, compress: bool) {
            out.push(kind);
            out.extend((count as u32).to_le_bytes());
            let stored = if compress {
                miniz_oxide::deflate::compress_to_vec_zlib(&bytes, 6)
            } else {
                bytes
            };
            out.extend((compress as u32).to_le_bytes());
            out.extend((stored.len() as u32).to_le_bytes());
            out.extend(stored);
        }
        fn write(out: &mut Vec<u8>, node: &Node, wide: bool, compress: bool) {
            let start = out.len();
            let header = if wide { 24 } else { 12 };
            out.resize(start + header, 0);
            out.push(node.name.len() as u8);
            out.extend(node.name.as_bytes());
            let props_start = out.len();
            for prop in &node.props {
                match prop {
                    Prop::Bool(v) => out.extend([b'C', *v as u8]),
                    Prop::Int(v) => {
                        out.push(b'L');
                        out.extend(v.to_le_bytes());
                    }
                    Prop::Float(v) => {
                        out.push(b'D');
                        out.extend(v.to_le_bytes());
                    }
                    Prop::Str(s) => {
                        out.push(b'S');
                        out.extend((s.len() as u32).to_le_bytes());
                        out.extend(s.as_bytes());
                    }
                    Prop::Raw(bytes) => {
                        out.push(b'R');
                        out.extend((bytes.len() as u32).to_le_bytes());
                        out.extend(bytes);
                    }
                    Prop::F64s(v) => array(
                        out,
                        b'd',
                        v.len(),
                        v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                        compress,
                    ),
                    Prop::F32s(v) => array(
                        out,
                        b'f',
                        v.len(),
                        v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                        compress,
                    ),
                    Prop::I32s(v) => array(
                        out,
                        b'i',
                        v.len(),
                        v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                        compress,
                    ),
                    Prop::I64s(v) => array(
                        out,
                        b'l',
                        v.len(),
                        v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                        compress,
                    ),
                    Prop::Bools(v) => array(
                        out,
                        b'b',
                        v.len(),
                        v.iter().map(|&x| x as u8).collect(),
                        compress,
                    ),
                }
            }
            let props_length = out.len() - props_start;
            for child in &node.children {
                write(out, child, wide, compress);
            }
            if !node.children.is_empty() {
                out.extend(std::iter::repeat_n(0, header + 1));
            }
            let mut fields = Vec::new();
            offset(&mut fields, out.len(), wide);
            offset(&mut fields, node.props.len(), wide);
            offset(&mut fields, props_length, wide);
            out[start..start + header].copy_from_slice(&fields);
        }
        for n in nodes {
            write(&mut out, n, wide, compress);
        }
        out.extend(std::iter::repeat_n(0, if wide { 25 } else { 13 }));
        out
    }

    #[test]
    fn binary_round_trip_in_both_header_widths() {
        let tree = vec![Node {
            name: "Objects".into(),
            props: vec![],
            children: vec![Node {
                name: "Geometry".into(),
                props: vec![
                    Prop::Int(42),
                    Prop::Str("Cube\0\u{1}Geometry".into()),
                    Prop::Str("Mesh".into()),
                ],
                children: vec![
                    Node {
                        name: "Vertices".into(),
                        props: vec![Prop::F64s(vec![0., 1., 2.5])],
                        children: vec![],
                    },
                    Node {
                        name: "PolygonVertexIndex".into(),
                        props: vec![Prop::I32s(vec![0, 1, -3])],
                        children: vec![],
                    },
                ],
            }],
        }];
        for (version, compress) in [(7400, true), (7500, false), (7700, true)] {
            let parsed = parse(&write_binary(&tree, version, compress)).unwrap();
            assert_eq!(parsed.version, version);
            let geometry = parsed.node("Objects").unwrap().child("Geometry").unwrap();
            assert_eq!(geometry.prop(0).unwrap().as_i64(), Some(42));
            assert_eq!(
                geometry.field("Vertices").unwrap().f64s().unwrap().as_ref(),
                &[0., 1., 2.5]
            );
            assert_eq!(
                geometry
                    .field("PolygonVertexIndex")
                    .unwrap()
                    .i32s()
                    .unwrap()
                    .as_ref(),
                &[0, 1, -3]
            );
        }
        let mut truncated = write_binary(&tree, 7400, true);
        truncated.truncate(truncated.len() / 2);
        assert!(parse(&truncated).is_err());
    }

    #[test]
    fn ascii_arrays_strings_and_comments() {
        let text = "; FBX 7.4.0 project file\n\
            ; comment\n\
            FBXHeaderExtension:  {\n\tFBXVersion: 7400\n}\n\
            Objects:  {\n\
            \tGeometry: 140, \"Geometry::Cube\", \"Mesh\" {\n\
            \t\tVertices: *6 {\n\t\t\ta: 0,1,2,\n3.5,-4e1,5\n\t\t} \n\
            \t\tPolygonVertexIndex: *3 {\n\t\t\ta: 0,1,-3\n\t\t} \n\
            \t\tShading: T\n\
            \t}\n\
            \tVideo: 9, \"Video::Tex\", \"Clip\" {\n\t\tContent: , \"aGVs\",\"bG8=\"\n\t}\n\
            }\n";
        let tree = parse(text.as_bytes()).unwrap();
        assert_eq!(tree.version, 7400);
        let objects = tree.node("Objects").unwrap();
        let geometry = objects.child("Geometry").unwrap();
        assert_eq!(geometry.prop(1).unwrap().as_str(), Some("Geometry::Cube"));
        assert_eq!(
            geometry.field("Vertices").unwrap().f64s().unwrap().as_ref(),
            &[0., 1., 2., 3.5, -40., 5.]
        );
        assert_eq!(
            geometry
                .field("PolygonVertexIndex")
                .unwrap()
                .i32s()
                .unwrap()
                .as_ref(),
            &[0, 1, -3]
        );
        assert_eq!(geometry.text("Shading"), Some("T"));
        let content: Vec<_> = objects
            .child("Video")
            .unwrap()
            .child("Content")
            .unwrap()
            .props
            .iter()
            .filter_map(Prop::as_str)
            .collect();
        assert_eq!(content, ["aGVs", "bG8="]);
        assert!(parse(b"Objects: {\n Geometry: 1 {\n").is_err());
    }
}
