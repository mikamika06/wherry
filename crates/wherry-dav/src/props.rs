use std::time::UNIX_EPOCH;

use roxmltree::{Document, Node, ParsingOptions};
use wherry_core::{Checksum, Entry, EntryKind, Error, Result};

use crate::checksum;
use crate::endpoint::{HrefPath, href_path, safe_name};

pub const DAV_NS: &str = "DAV:";
pub const OC_NS: &str = "http://owncloud.org/ns";
pub const MS_NS: &str = "urn:schemas-microsoft-com:";

pub const PROPFIND_BODY: &str = concat!(
    r#"<?xml version="1.0" encoding="utf-8"?>"#,
    r#"<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:prop>"#,
    r#"<d:resourcetype/><d:getcontentlength/><d:getlastmodified/><d:getetag/><oc:checksums/>"#,
    r#"</d:prop></d:propfind>"#
);

pub const ALLPROP_BODY: &str =
    r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:allprop/></d:propfind>"#;

#[derive(Clone, Debug, PartialEq)]
pub struct Resource {
    pub href: HrefPath,
    pub ok: bool,
    pub status: Option<u16>,
    pub collection: Option<bool>,
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub etag: Option<String>,
    pub checksums: Vec<Checksum>,
}

impl Resource {
    pub fn is_dir(&self) -> bool {
        self.collection.unwrap_or(self.href.trailing_slash)
    }

    pub fn to_entry(&self, name: String) -> Entry {
        let kind = if self.is_dir() { EntryKind::Dir } else { EntryKind::File };
        let mut e = Entry::new(name, kind, if kind == EntryKind::File { self.size.unwrap_or(0) } else { 0 });
        e.modified = self.modified;
        e
    }
}

fn is(node: &Node, ns: &str, name: &str) -> bool {
    node.is_element()
        && node.tag_name().name().eq_ignore_ascii_case(name)
        && match node.tag_name().namespace() {
            Some(n) => n == ns,
            None => true,
        }
}

fn text(node: &Node) -> String {
    node.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect::<String>().trim().to_string()
}

pub fn status_code(line: &str) -> Option<u16> {
    let mut it = line.split_whitespace();
    let first = it.next()?;
    if first.to_ascii_uppercase().starts_with("HTTP/") { it.next()?.parse().ok() } else { first.parse().ok() }
}

fn ok_status(code: u16) -> bool {
    (200..300).contains(&code)
}

fn parse_doc(xml: &str) -> Result<Document<'_>> {
    let opts = ParsingOptions { allow_dtd: true, ..ParsingOptions::default() };
    Document::parse_with_options(xml, opts).map_err(|e| Error::Protocol(format!("invalid XML from server: {e}")))
}

pub fn body_text(bytes: &[u8]) -> String {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    String::from_utf8_lossy(b).into_owned()
}

fn apply_prop(res: &mut Resource, p: Node) {
    if is(&p, DAV_NS, "resourcetype") {
        res.collection = Some(p.children().any(|c| is(&c, DAV_NS, "collection")));
    } else if is(&p, DAV_NS, "iscollection") {
        let t = text(&p);
        if !t.is_empty() && res.collection.is_none() {
            res.collection = Some(t == "1" || t.eq_ignore_ascii_case("true"));
        }
    } else if is(&p, DAV_NS, "getcontentlength") {
        if let Ok(n) = text(&p).parse::<u64>() {
            res.size = Some(n);
        }
    } else if is(&p, DAV_NS, "getlastmodified") {
        if let Some(t) = parse_http_date(&text(&p)) {
            res.modified = Some(t);
        }
    } else if is(&p, DAV_NS, "getetag") {
        let t = text(&p);
        if !t.is_empty() {
            res.etag = Some(t);
        }
    } else if p.is_element() && p.tag_name().name() == "checksums" && p.tag_name().namespace() == Some(OC_NS) {
        for c in p.descendants().filter(|c| c.is_element() && c.tag_name().name() == "checksum") {
            res.checksums.extend(checksum::parse_oc_checksums(&text(&c)));
        }
    }
}

pub fn parse_multistatus(xml: &str, request_path: &str) -> Result<Vec<Resource>> {
    let doc = parse_doc(xml)?;
    let root = doc.root_element();
    if !is(&root, DAV_NS, "multistatus") {
        return Err(Error::Protocol(format!("expected a WebDAV multistatus, got <{}>", root.tag_name().name())));
    }
    let mut out = Vec::new();
    for resp in root.children().filter(|n| is(n, DAV_NS, "response")) {
        let hrefs: Vec<String> = resp.children().filter(|n| is(n, DAV_NS, "href")).map(|n| text(&n)).collect();
        let status = resp.children().find(|n| is(n, DAV_NS, "status")).and_then(|n| status_code(&text(&n)));
        let res_template = |href: &str| -> Option<Resource> {
            Some(Resource {
                href: href_path(href, request_path)?,
                ok: false,
                status,
                collection: None,
                size: None,
                modified: None,
                etag: None,
                checksums: Vec::new(),
            })
        };
        let propstats: Vec<Node> = resp.children().filter(|n| is(n, DAV_NS, "propstat")).collect();
        if propstats.is_empty() {
            for h in &hrefs {
                if let Some(mut r) = res_template(h) {
                    r.ok = status.is_none_or(ok_status);
                    out.push(r);
                }
            }
            continue;
        }
        let Some(first) = hrefs.first() else { continue };
        let Some(mut r) = res_template(first) else { continue };
        let mut any_ok = false;
        for ps in propstats {
            let code =
                ps.children().find(|n| is(n, DAV_NS, "status")).and_then(|n| status_code(&text(&n))).unwrap_or(200);
            if !ok_status(code) {
                continue;
            }
            any_ok = true;
            for prop in ps.children().filter(|n| is(n, DAV_NS, "prop")) {
                for p in prop.children().filter(|n| n.is_element()) {
                    apply_prop(&mut r, p);
                }
            }
        }
        r.ok = match status {
            Some(c) => ok_status(c),
            None => any_ok,
        };
        out.push(r);
    }
    Ok(out)
}

pub fn path_segments(path: &str) -> Vec<String> {
    wherry_core::path::components(path)
}

fn find_self(resources: &[Resource], target: &[String]) -> Option<usize> {
    if let Some(i) = resources.iter().position(|r| r.href.segments == target) {
        return Some(i);
    }
    if resources.len() == 1 {
        let s = &resources[0].href.segments;
        let suffix = s.len() >= target.len() && s[s.len() - target.len()..] == *target;
        return (suffix && resources[0].is_dir()).then_some(0);
    }
    let shortest = (0..resources.len()).min_by_key(|&i| resources[i].href.segments.len())?;
    let base = &resources[shortest].href.segments;
    let all_children = resources
        .iter()
        .enumerate()
        .all(|(i, r)| i == shortest || (r.href.segments.len() == base.len() + 1 && r.href.segments.starts_with(base)));
    all_children.then_some(shortest)
}

pub struct Listing {
    pub this: Option<Resource>,
    pub children: Vec<Resource>,
    pub skipped: Vec<String>,
}

pub fn split_listing(mut resources: Vec<Resource>, target_path: &str) -> Listing {
    let target = path_segments(target_path);
    let this = find_self(&resources, &target).map(|i| resources.remove(i));
    let mut children = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in resources {
        if !r.ok {
            continue;
        }
        match r.href.name() {
            Some(n) if safe_name(n) => {
                if seen.insert(n.to_string()) {
                    children.push(r);
                }
            }
            other => skipped.push(other.unwrap_or("").to_string()),
        }
    }
    Listing { this, children, skipped }
}

pub fn statuses(xml: &str) -> Result<Vec<(String, u16)>> {
    let doc = parse_doc(xml)?;
    let root = doc.root_element();
    if !is(&root, DAV_NS, "multistatus") {
        return Err(Error::Protocol(format!("expected a WebDAV multistatus, got <{}>", root.tag_name().name())));
    }
    let mut out = Vec::new();
    for resp in root.children().filter(|n| is(n, DAV_NS, "response")) {
        let href = resp.children().find(|n| is(n, DAV_NS, "href")).map(|n| text(&n)).unwrap_or_default();
        if let Some(code) = resp.children().find(|n| is(n, DAV_NS, "status")).and_then(|n| status_code(&text(&n))) {
            out.push((href.clone(), code));
        }
        for ps in resp.children().filter(|n| is(n, DAV_NS, "propstat")) {
            if let Some(code) = ps.children().find(|n| is(n, DAV_NS, "status")).and_then(|n| status_code(&text(&n))) {
                out.push((href.clone(), code));
            }
        }
    }
    Ok(out)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn proppatch_body(ns: &str, name: &str, value: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><d:propertyupdate xmlns:d="DAV:" xmlns:x="{}"><d:set><d:prop><x:{name}>{}</x:{name}></d:prop></d:set></d:propertyupdate>"#,
        xml_escape(ns),
        xml_escape(value)
    )
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn month_num(s: &str) -> Option<i64> {
    let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let l = s.get(..3)?.to_ascii_lowercase();
    months.iter().position(|m| *m == l).map(|i| i as i64 + 1)
}

fn hms(s: &str) -> Option<(i64, i64, i64)> {
    let mut it = s.split(':');
    let h = it.next()?.parse().ok()?;
    let m = it.next()?.parse().ok()?;
    let sec: f64 = it.next().unwrap_or("0").parse().ok()?;
    Some((h, m, sec as i64))
}

fn parse_iso8601(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 10 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    if s.get(4..5)? != "-" || s.get(7..8)? != "-" {
        return None;
    }
    let mo: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    let rest = s.get(10..)?.trim_start_matches(['T', 't', ' ']);
    let (time_part, offset) = if rest.is_empty() {
        ("00:00:00", 0)
    } else if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t, 0)
    } else if let Some(i) = rest.rfind(['+', '-']).filter(|&i| i >= 5) {
        let (t, off) = rest.split_at(i);
        let sign = if off.starts_with('-') { -1 } else { 1 };
        let digits: String = off[1..].chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() != 4 {
            return None;
        }
        let oh: i64 = digits[..2].parse().ok()?;
        let om: i64 = digits[2..].parse().ok()?;
        (t, sign * (oh * 3600 + om * 60))
    } else {
        (rest, 0)
    };
    let (h, mi, sec) = hms(time_part)?;
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec - offset)
}

fn parse_loose_rfc1123(s: &str) -> Option<i64> {
    let words: Vec<&str> = s.split([' ', ',', '-']).filter(|w| !w.is_empty()).collect();
    let words: Vec<&str> =
        if words.first().is_some_and(|w| w.chars().all(|c| c.is_ascii_alphabetic())) && month_num(words[0]).is_none() {
            words[1..].to_vec()
        } else {
            words
        };
    if words.len() < 4 {
        return None;
    }
    let (d, mo, y, t) = if let Some(m) = month_num(words[0]) {
        (words[1].parse::<i64>().ok()?, m, words[3].parse::<i64>().ok()?, words[2])
    } else {
        (words[0].parse::<i64>().ok()?, month_num(words[1])?, words[2].parse::<i64>().ok()?, words[3])
    };
    let y = if y < 100 { if y < 70 { 2000 + y } else { 1900 + y } } else { y };
    let (h, mi, sec) = hms(t)?;
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec)
}

pub fn parse_http_date(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(t) = httpdate::parse_http_date(s) {
        return Some(match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        });
    }
    if s.as_bytes().first().is_some_and(u8::is_ascii_digit) && s.as_bytes().get(4) == Some(&b'-') {
        return parse_iso8601(s);
    }
    parse_loose_rfc1123(s)
}

pub fn format_http_date(secs: i64) -> String {
    httpdate::fmt_http_date(UNIX_EPOCH + std::time::Duration::from_secs(secs.max(0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wherry_core::HashKind;

    const APACHE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:ns1="http://owncloud.org/ns" xmlns:ns0="DAV:">
<D:response xmlns:lp1="DAV:" xmlns:lp2="http://apache.org/dav/props/">
<D:href>/dav/docs/</D:href>
<D:propstat>
<D:prop>
<lp1:resourcetype><D:collection/></lp1:resourcetype>
<lp1:getlastmodified>Mon, 21 Dec 2026 09:00:00 GMT</lp1:getlastmodified>
<lp1:getetag>"1000-5e9d2a1b3c4d5"</lp1:getetag>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
<D:propstat>
<D:prop>
<lp1:getcontentlength/>
<ns1:checksums/>
</D:prop>
<D:status>HTTP/1.1 404 Not Found</D:status>
</D:propstat>
</D:response>
<D:response xmlns:lp1="DAV:" xmlns:lp2="http://apache.org/dav/props/">
<D:href>/dav/docs/report%202026.pdf</D:href>
<D:propstat>
<D:prop>
<lp1:resourcetype/>
<lp1:getcontentlength>48213</lp1:getcontentlength>
<lp1:getlastmodified>Tue, 22 Dec 2026 08:30:15 GMT</lp1:getlastmodified>
<lp1:getetag>"bc55-5e9d2a1b3c4d5"</lp1:getetag>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
<D:propstat>
<D:prop>
<ns1:checksums/>
</D:prop>
<D:status>HTTP/1.1 404 Not Found</D:status>
</D:propstat>
</D:response>
<D:response xmlns:lp1="DAV:" xmlns:lp2="http://apache.org/dav/props/">
<D:href>/dav/docs/sub%20dir/</D:href>
<D:propstat>
<D:prop>
<lp1:resourcetype><D:collection/></lp1:resourcetype>
<lp1:getlastmodified>Tue, 22 Dec 2026 07:00:00 GMT</lp1:getlastmodified>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>
</D:multistatus>
"#;

    const NGINX: &str = r#"<?xml version="1.0" encoding="utf-8" ?>
<D:multistatus xmlns:D="DAV:">
<D:response>
<D:href>/files/</D:href>
<D:propstat>
<D:prop>
<D:getlastmodified>Tue, 22 Dec 2026 08:00:00 GMT</D:getlastmodified>
<D:resourcetype><D:collection/></D:resourcetype>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>
<D:response>
<D:href>/files/a%20b.txt</D:href>
<D:propstat>
<D:prop>
<D:getcontentlength>12</D:getcontentlength>
<D:getlastmodified>Tue, 22 Dec 2026 08:00:01 GMT</D:getlastmodified>
<D:resourcetype></D:resourcetype>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>
<D:response>
<D:href>/files/empty/</D:href>
<D:propstat>
<D:prop>
<D:getlastmodified>Tue, 22 Dec 2026 08:00:02 GMT</D:getlastmodified>
<D:resourcetype><D:collection/></D:resourcetype>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>
</D:multistatus>
"#;

    const NEXTCLOUD: &str = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:s="http://sabredav.org/ns" xmlns:oc="http://owncloud.org/ns" xmlns:nc="http://nextcloud.org/ns">
 <d:response>
  <d:href>/remote.php/dav/files/bob/Documents/</d:href>
  <d:propstat>
   <d:prop>
    <d:resourcetype><d:collection/></d:resourcetype>
    <d:getlastmodified>Tue, 22 Dec 2026 08:00:00 GMT</d:getlastmodified>
    <d:getetag>&quot;6767a3f0b1c2d&quot;</d:getetag>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
  <d:propstat>
   <d:prop>
    <d:getcontentlength/>
    <oc:checksums/>
   </d:prop>
   <d:status>HTTP/1.1 404 Not Found</d:status>
  </d:propstat>
 </d:response>
 <d:response>
  <d:href>/remote.php/dav/files/bob/Documents/Caf%c3%a9%20%26%20Bar%20%2b%231.md</d:href>
  <d:propstat>
   <d:prop>
    <d:resourcetype/>
    <d:getcontentlength>3</d:getcontentlength>
    <d:getlastmodified>Tue, 22 Dec 2026 08:01:00 GMT</d:getlastmodified>
    <d:getetag>&quot;8f2b7a1c6d5e4f3a2b1c0d9e8f7a6b5c&quot;</d:getetag>
    <oc:checksums><oc:checksum>SHA1:a9993e364706816aba3e25717850c26c9cd0d89d MD5:900150983cd24fb0d6963f7d28e17f72 ADLER32:024d0127</oc:checksum></oc:checksums>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
 </d:response>
 <d:response>
  <d:href>/remote.php/dav/files/bob/Documents/Photos/</d:href>
  <d:propstat>
   <d:prop>
    <d:resourcetype><d:collection/></d:resourcetype>
    <d:getlastmodified>Tue, 22 Dec 2026 08:02:00 GMT</d:getlastmodified>
    <d:getetag>&quot;6767a3f0b1c2e&quot;</d:getetag>
   </d:prop>
   <d:status>HTTP/1.1 200 OK</d:status>
  </d:propstat>
  <d:propstat>
   <d:prop><d:getcontentlength/><oc:checksums/></d:prop>
   <d:status>HTTP/1.1 404 Not Found</d:status>
  </d:propstat>
 </d:response>
</d:multistatus>
"#;

    const RCLONE: &str = r#"<?xml version="1.0" encoding="UTF-8"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>/</D:href><D:propstat><D:prop><D:resourcetype><D:collection xmlns:D="DAV:"/></D:resourcetype><D:getlastmodified>Tue, 22 Dec 2026 08:00:00 GMT</D:getlastmodified></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat><D:propstat><D:prop><D:getcontentlength></D:getcontentlength><D:getetag></D:getetag><checksums xmlns="http://owncloud.org/ns"></checksums></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response><D:response><D:href>/hello%20world.txt</D:href><D:propstat><D:prop><D:resourcetype></D:resourcetype><D:getcontentlength>11</D:getcontentlength><D:getlastmodified>Tue, 22 Dec 2026 08:00:05 GMT</D:getlastmodified><D:getetag>"1882c1f2a0e3b2c0b"</D:getetag><checksums xmlns="http://owncloud.org/ns"><checksum xmlns="http://owncloud.org/ns">MD5:5eb63bbbe01eeed093cb22bb8f5acdc3</checksum></checksums></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response><D:response><D:href>/%E6%97%A5%E6%9C%AC/</D:href><D:propstat><D:prop><D:resourcetype><D:collection xmlns:D="DAV:"/></D:resourcetype><D:getlastmodified>Tue, 22 Dec 2026 08:00:06 GMT</D:getlastmodified></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"#;

    const IIS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:b="urn:uuid:c2f41010-65b3-11d1-a29f-00aa00c14882/">
<D:response>
<D:href>http://server.example.com/Share/</D:href>
<D:propstat><D:status>HTTP/1.1 200 OK</D:status>
<D:prop>
<D:getcontentlength b:dt="int">0</D:getcontentlength>
<D:getlastmodified b:dt="dateTime.rfc1123">Tue, 22 Dec 2026 08:00:00 GMT</D:getlastmodified>
<D:getetag>"a1b2c3d4e5f6d71:0"</D:getetag>
<D:resourcetype><D:collection/></D:resourcetype>
</D:prop></D:propstat>
</D:response>
<D:response>
<D:href>http://server.example.com/Share/Budget%202027.xlsx</D:href>
<D:propstat><D:status>HTTP/1.1 200 OK</D:status>
<D:prop>
<D:getcontentlength b:dt="int">20480</D:getcontentlength>
<D:getlastmodified b:dt="dateTime.rfc1123">Tue, 22 Dec 2026 06:15:00 GMT</D:getlastmodified>
<D:getetag>"80b2c3d4e5f6d71:0"</D:getetag>
<D:resourcetype/>
</D:prop></D:propstat>
</D:response>
<D:response>
<D:href>http://server.example.com/Share/Archive</D:href>
<D:propstat><D:status>HTTP/1.1 200 OK</D:status>
<D:prop>
<D:iscollection b:dt="boolean">1</D:iscollection>
<D:getlastmodified b:dt="dateTime.rfc1123">Mon, 21 Dec 2026 06:15:00 GMT</D:getlastmodified>
</D:prop></D:propstat>
</D:response>
<D:response>
<D:href>http://server.example.com/Share/private/</D:href>
<D:status>HTTP/1.1 403 Forbidden</D:status>
</D:response>
</D:multistatus>
"#;

    fn names(l: &Listing) -> Vec<(String, EntryKind, u64)> {
        l.children
            .iter()
            .map(|r| {
                let e = r.to_entry(r.href.name().unwrap().to_string());
                (e.name, e.kind, e.size)
            })
            .collect()
    }

    #[test]
    fn apache() {
        let rs = parse_multistatus(APACHE, "/dav/docs/").unwrap();
        assert_eq!(rs.len(), 3);
        let l = split_listing(rs, "/dav/docs");
        assert_eq!(l.this.as_ref().unwrap().collection, Some(true));
        assert_eq!(l.this.as_ref().unwrap().size, None);
        assert_eq!(
            names(&l),
            vec![("report 2026.pdf".into(), EntryKind::File, 48213), ("sub dir".into(), EntryKind::Dir, 0)]
        );
        assert_eq!(l.children[0].modified, Some(days_from_civil(2026, 12, 22) * 86400 + 8 * 3600 + 30 * 60 + 15));
        assert!(l.children[0].checksums.is_empty());
        assert_eq!(l.children[0].etag.as_deref(), Some("\"bc55-5e9d2a1b3c4d5\""));
    }

    #[test]
    fn nginx() {
        let l = split_listing(parse_multistatus(NGINX, "/files/").unwrap(), "/files");
        assert!(l.this.is_some());
        assert_eq!(names(&l), vec![("a b.txt".into(), EntryKind::File, 12), ("empty".into(), EntryKind::Dir, 0)]);
    }

    #[test]
    fn nextcloud() {
        let l = split_listing(
            parse_multistatus(NEXTCLOUD, "/remote.php/dav/files/bob/Documents/").unwrap(),
            "/remote.php/dav/files/bob/Documents",
        );
        assert_eq!(l.this.as_ref().unwrap().etag.as_deref(), Some("\"6767a3f0b1c2d\""));
        assert_eq!(
            names(&l),
            vec![("Café & Bar +#1.md".into(), EntryKind::File, 3), ("Photos".into(), EntryKind::Dir, 0)]
        );
        let best = checksum::best(l.children[0].checksums.clone()).unwrap();
        assert_eq!(best.kind, HashKind::Sha1);
        assert_eq!(best.hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn rclone() {
        let l = split_listing(parse_multistatus(RCLONE, "/").unwrap(), "/");
        assert_eq!(l.this.as_ref().unwrap().href.segments.len(), 0);
        assert_eq!(
            names(&l),
            vec![("hello world.txt".into(), EntryKind::File, 11), ("日本".into(), EntryKind::Dir, 0)]
        );
        assert_eq!(l.children[0].checksums, vec![Checksum::new(HashKind::Md5, "5eb63bbbe01eeed093cb22bb8f5acdc3")]);
    }

    #[test]
    fn iis() {
        let l = split_listing(parse_multistatus(IIS, "/Share/").unwrap(), "/Share");
        assert!(l.this.is_some());
        assert_eq!(
            names(&l),
            vec![("Budget 2027.xlsx".into(), EntryKind::File, 20480), ("Archive".into(), EntryKind::Dir, 0)]
        );
    }

    #[test]
    fn relative_and_proxied_hrefs() {
        let xml = r#"<multistatus xmlns="DAV:"><response><href>./</href><propstat><prop><resourcetype><collection/></resourcetype></prop><status>HTTP/1.1 200 OK</status></propstat></response><response><href>f%20one.txt</href><propstat><prop><getcontentlength>5</getcontentlength></prop><status>HTTP/1.1 200 OK</status></propstat></response><response><href>../dir/sub/</href><propstat><prop><resourcetype><collection/></resourcetype></prop><status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#;
        let l = split_listing(parse_multistatus(xml, "/a/dir/").unwrap(), "/a/dir");
        assert_eq!(l.this.as_ref().unwrap().href.path(), "/a/dir");
        assert_eq!(names(&l), vec![("f one.txt".into(), EntryKind::File, 5), ("sub".into(), EntryKind::Dir, 0)]);
        let proxied = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/internal/root/x/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:response><d:href>/internal/root/x/y.bin</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>9</d:getcontentlength></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let l = split_listing(parse_multistatus(proxied, "/public/x/").unwrap(), "/public/x");
        assert_eq!(l.this.as_ref().unwrap().href.path(), "/internal/root/x");
        assert_eq!(names(&l), vec![("y.bin".into(), EntryKind::File, 9)]);
        let only_self = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/internal/public/x/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let l = split_listing(parse_multistatus(only_self, "/public/x/").unwrap(), "/public/x");
        assert!(l.this.is_some());
        assert!(l.children.is_empty());
    }

    #[test]
    fn hostile_names_are_skipped() {
        let xml = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/d/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:response><d:href>/d/a%2Fb</d:href><d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:response><d:href>/d/%2E%2E</d:href><d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:response><d:href>/d/ok</d:href><d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:response><d:href>/d/ok</d:href><d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let l = split_listing(parse_multistatus(xml, "/d/").unwrap(), "/d");
        assert_eq!(names(&l), vec![("ok".into(), EntryKind::File, 0)]);
        assert_eq!(l.skipped, vec!["a/b".to_string(), "..".to_string()]);
    }

    #[test]
    fn errors_and_statuses() {
        assert!(parse_multistatus("<html><body>hi</body></html>", "/").is_err());
        assert!(parse_multistatus("not xml", "/").is_err());
        let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>/d/locked.txt</d:href><d:status>HTTP/1.1 423 Locked</d:status></d:response><d:response><d:href>/d/</d:href><d:propstat><d:prop><x:lastmodified xmlns:x="DAV:"/></d:prop><d:status>HTTP/1.1 403 Forbidden</d:status></d:propstat></d:response></d:multistatus>"#;
        assert_eq!(statuses(xml).unwrap(), vec![("/d/locked.txt".to_string(), 423), ("/d/".to_string(), 403)]);
        assert_eq!(status_code("HTTP/1.1 207 Multi-Status"), Some(207));
        assert_eq!(status_code("HTTP/2 200"), Some(200));
    }

    #[test]
    fn dates() {
        let t = days_from_civil(2026, 12, 22) * 86400 + 8 * 3600 + 30 * 60 + 15;
        assert_eq!(parse_http_date("Tue, 22 Dec 2026 08:30:15 GMT"), Some(t));
        assert_eq!(parse_http_date("Tuesday, 22-Dec-26 08:30:15 GMT"), Some(t));
        assert_eq!(parse_http_date("Tue Dec 22 08:30:15 2026"), Some(t));
        assert_eq!(parse_http_date("Tue, 22 Dec 2026 08:30:15 +0000"), Some(t));
        assert_eq!(parse_http_date("2026-12-22T08:30:15Z"), Some(t));
        assert_eq!(parse_http_date("2026-12-22T10:30:15.250+02:00"), Some(t));
        assert_eq!(parse_http_date("2026-12-22 08:30:15"), Some(t));
        assert_eq!(parse_http_date(""), None);
        assert_eq!(parse_http_date("garbage"), None);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(format_http_date(t), "Tue, 22 Dec 2026 08:30:15 GMT");
        assert_eq!(parse_http_date(&format_http_date(1_700_000_000)), Some(1_700_000_000));
    }

    #[test]
    fn proppatch() {
        let b = proppatch_body(DAV_NS, "lastmodified", "1700000000");
        assert!(b.contains(r#"<x:lastmodified>1700000000</x:lastmodified>"#));
        assert!(b.contains(r#"xmlns:x="DAV:""#));
        let doc = Document::parse(&b).unwrap();
        assert_eq!(doc.root_element().tag_name().name(), "propertyupdate");
    }
}
