#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub code: u16,
    pub lines: Vec<String>,
}

impl Reply {
    pub fn is_preliminary(&self) -> bool {
        self.code / 100 == 1
    }

    pub fn is_success(&self) -> bool {
        self.code / 100 == 2
    }

    pub fn first_text(&self) -> &str {
        self.lines.first().map(|l| strip_code(l, self.code)).unwrap_or("")
    }

    pub fn message(&self) -> String {
        let parts: Vec<&str> =
            self.lines.iter().map(|l| strip_code(l, self.code).trim()).filter(|t| !t.is_empty()).collect();
        parts.join(" ")
    }

    pub fn inner_lines(&self) -> &[String] {
        if self.lines.len() > 2 { &self.lines[1..self.lines.len() - 1] } else { &[] }
    }
}

fn code_of(line: &str) -> Option<u16> {
    let b = line.as_bytes();
    if b.len() < 3 || !b[..3].iter().all(u8::is_ascii_digit) || !(b'1'..=b'5').contains(&b[0]) {
        return None;
    }
    if b.len() > 3 && b[3] != b' ' && b[3] != b'-' {
        return None;
    }
    line[..3].parse().ok()
}

fn strip_code(line: &str, code: u16) -> &str {
    if code_of(line) == Some(code) { if line.len() > 3 { &line[4..] } else { "" } } else { line }
}

#[derive(Default)]
pub struct ReplyBuilder {
    code: Option<u16>,
    lines: Vec<String>,
}

impl ReplyBuilder {
    pub fn push(&mut self, line: String) -> Result<Option<Reply>, String> {
        match self.code {
            None => {
                if line.trim().is_empty() {
                    return Ok(None);
                }
                let code = code_of(&line).ok_or_else(|| format!("malformed reply from server: {line:?}"))?;
                let multi = line.as_bytes().get(3) == Some(&b'-');
                self.lines.push(line);
                if multi {
                    self.code = Some(code);
                    Ok(None)
                } else {
                    Ok(Some(Reply { code, lines: std::mem::take(&mut self.lines) }))
                }
            }
            Some(code) => {
                let last = code_of(&line) == Some(code) && line.as_bytes().get(3) != Some(&b'-');
                self.lines.push(line);
                if last {
                    self.code = None;
                    Ok(Some(Reply { code, lines: std::mem::take(&mut self.lines) }))
                } else {
                    Ok(None)
                }
            }
        }
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }
}

pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(lines: &[&str]) -> Vec<Reply> {
        let mut b = ReplyBuilder::default();
        let mut out = Vec::new();
        for l in lines {
            if let Some(r) = b.push(l.to_string()).unwrap() {
                out.push(r);
            }
        }
        out
    }

    #[test]
    fn single_and_multi_line() {
        let r = feed(&["220 ready"]);
        assert_eq!(r[0].code, 220);
        assert_eq!(r[0].message(), "ready");
        let r = feed(&["211-Features:", " MDTM", "211-not the end", "212 other code", " SIZE", "211 End"]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].code, 211);
        assert_eq!(r[0].lines.len(), 6);
        assert_eq!(r[0].inner_lines().len(), 4);
        let r = feed(&["", "230"]);
        assert_eq!(r[0].code, 230);
        assert_eq!(r[0].message(), "");
        let r = feed(&["150-a", "150", "226 done"]);
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].code, 226);
    }

    #[test]
    fn malformed() {
        let mut b = ReplyBuilder::default();
        assert!(b.push("hello".into()).is_err());
        assert!(b.push("2200 x".into()).is_err());
        assert!(b.push("650 x".into()).is_err());
    }

    #[test]
    fn latin1_fallback() {
        assert_eq!(decode(b"caf\xe9"), "caf\u{e9}");
        assert_eq!(decode("café".as_bytes()), "café");
    }
}
