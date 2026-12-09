//! Public MEGA links. Every accepted form is reduced to
//! `https://mega.nz/{file|folder}/<handle>#<key>` before it reaches the SDK.
use anyhow::{Result, bail, ensure};
use zeroize::Zeroizing;

const INVALID: &str = "Invalid MEGA link";
const HOSTS: [&str; 2] = ["mega.nz", "mega.co.nz"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
}

#[derive(Clone)]
pub struct Link {
    pub kind: Kind,
    handle: String,
    key: Option<Zeroizing<String>>,
    /// A file or folder inside the linked folder.
    pub item: Option<u64>,
}

pub enum Parsed {
    Plain(Link),
    /// A `#P!` link. The SDK decrypts it with the password.
    Protected(Zeroizing<String>),
}

/// Whether `text` points at a MEGA host. Remote paths start with `/`, so
/// nothing a remote path could be is recognized here.
pub fn recognized(text: &str) -> bool {
    host_rest(text.trim()).is_some()
}

pub fn parse(text: &str) -> Result<Parsed> {
    let text = text.trim().trim_start_matches('<').trim_end_matches('>');
    ensure!(!text.contains(char::is_control), INVALID);
    let rest = host_rest(text).ok_or_else(|| anyhow::anyhow!(INVALID))?;
    let (path, fragment) = match rest.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment)),
        None => (rest, None),
    };
    // Sites that share links add tracking parameters before the key.
    let path = path.split('?').next().unwrap_or_default();
    let path = path.trim_end_matches('/');
    let mut segments = path.split('/').skip(1);
    let (first, second) = (segments.next(), segments.next());
    ensure!(segments.next().is_none(), INVALID);
    match (first, second) {
        (None, _) | (Some("embed"), None) => {
            legacy(fragment.ok_or_else(|| anyhow::anyhow!(INVALID))?)
        }
        (Some("file" | "embed"), Some(target)) => {
            let (handle, key) = split_key(target, fragment)?;
            ensure!(!key.contains('/'), INVALID);
            Link::parsed(Kind::File, handle, key, None)
        }
        (Some("folder"), Some(target)) => {
            let (handle, key) = split_key(target, fragment)?;
            let (key, item) = match key.split_once('/') {
                None => (key, None),
                Some((key, inner)) => match inner.split_once('/') {
                    Some(("file" | "folder", item)) => (key, Some(item)),
                    _ => bail!(INVALID),
                },
            };
            Link::parsed(Kind::Folder, handle, key, item)
        }
        (Some("collection"), _) => bail!("Album links aren’t supported"),
        _ => bail!(INVALID),
    }
}

/// Reads the link the SDK decrypts from a `#P!` link. For folders the SDK
/// encodes a 32-byte buffer of which only the first 16 bytes are the key, so
/// the key arrives 43 characters long. The first 22 carry the 16 bytes.
pub fn parse_decrypted(text: &str) -> Result<Link> {
    let key = text
        .bytes()
        .rev()
        .take_while(|&c| base64url_char(c))
        .count();
    let folder = text.contains("/folder/") || text.contains("#F!");
    let text = if folder && key == 43 {
        &text[..text.len() - 21]
    } else {
        text
    };
    match parse(text)? {
        Parsed::Plain(link) if !link.missing_key() && link.item.is_none() => Ok(link),
        _ => bail!("Could not open the protected link"),
    }
}

/// `#!handle!key`, `#F!handle!key[!item|?item]` and `#P!data`.
fn legacy(fragment: &str) -> Result<Parsed> {
    if let Some(data) = fragment.strip_prefix("P!") {
        ensure!(!data.is_empty() && base64url(data), INVALID);
        return Ok(Parsed::Protected(Zeroizing::new(format!(
            "https://mega.nz/#P!{data}"
        ))));
    }
    if let Some(rest) = fragment.strip_prefix("F!") {
        let mut parts = rest.splitn(3, ['!', '?']);
        let handle = parts.next().unwrap_or_default();
        let key = parts.next().unwrap_or_default();
        return Link::parsed(Kind::Folder, handle, key, parts.next());
    }
    let rest = fragment
        .strip_prefix('!')
        .ok_or_else(|| anyhow::anyhow!(INVALID))?;
    let (handle, key) = rest.split_once('!').unwrap_or((rest, ""));
    Link::parsed(Kind::File, handle, key, None)
}

/// The key follows the handle after `#`, or after `!` in older links.
fn split_key<'a>(target: &'a str, fragment: Option<&'a str>) -> Result<(&'a str, &'a str)> {
    Ok(match (target.split_once('!'), fragment) {
        (Some(_), Some(_)) => bail!(INVALID),
        (Some((handle, key)), None) => (handle, key),
        (None, fragment) => (target, fragment.unwrap_or_default()),
    })
}

impl Link {
    fn parsed(kind: Kind, handle: &str, key: &str, item: Option<&str>) -> Result<Parsed> {
        ensure!(handle.len() == 8 && base64url(handle), INVALID);
        let item = item.map(node_handle).transpose()?;
        let mut link = Link {
            kind,
            handle: handle.to_owned(),
            key: None,
            item,
        };
        if !key.is_empty() {
            link.set_key(key)?;
        }
        Ok(Parsed::Plain(link))
    }

    pub fn missing_key(&self) -> bool {
        self.key.is_none()
    }

    /// Sets a key the user entered separately from the link.
    pub fn set_key(&mut self, key: &str) -> Result<()> {
        let key = key.trim().trim_start_matches(['#', '!']);
        let length = match self.kind {
            Kind::File => 43,
            Kind::Folder => 22,
        };
        let raw = key.trim_end_matches('=');
        ensure!(
            raw.len() == length
                && base64url(raw)
                && (key.len() == length || key.len() == length.next_multiple_of(4)),
            "Invalid decryption key for this link"
        );
        self.key = Some(Zeroizing::new(raw.to_owned()));
        Ok(())
    }

    pub fn canonical(&self) -> Result<Zeroizing<String>> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("This link has no decryption key"))?;
        let kind = match self.kind {
            Kind::File => "file",
            Kind::Folder => "folder",
        };
        Ok(Zeroizing::new(format!(
            "https://mega.nz/{kind}/{}#{}",
            self.handle,
            key.as_str()
        )))
    }
}

fn host_rest(text: &str) -> Option<&str> {
    let text = strip(text, "https://")
        .or_else(|| strip(text, "http://"))
        .unwrap_or(text);
    let text = strip(text, "www.").unwrap_or(text);
    HOSTS
        .iter()
        .find_map(|host| strip(text, host))
        .filter(|rest| rest.is_empty() || rest.starts_with(['/', '#']))
}

fn strip<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn base64url(text: &str) -> bool {
    text.bytes().all(base64url_char)
}

fn base64url_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_'
}

/// Decodes an 8-character node handle the way the SDK does: six bytes,
/// little-endian.
fn node_handle(text: &str) -> Result<u64> {
    ensure!(text.len() == 8 && base64url(text), INVALID);
    let bits = text.bytes().fold(0u64, |bits, c| {
        let digit = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            _ => 63,
        };
        bits << 6 | u64::from(digit)
    });
    let mut bytes = [0u8; 8];
    bytes[..6].copy_from_slice(&bits.to_be_bytes()[2..]);
    Ok(u64::from_le_bytes(bytes))
}

/// The inverse of `node_handle`, for tests that build links to an item.
#[cfg(test)]
pub fn encode_handle(handle: u64) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 8];
    bytes[2..].copy_from_slice(&handle.to_le_bytes()[..6]);
    let bits = u64::from_be_bytes(bytes);
    (0..8)
        .map(|i| DIGITS[(bits >> (42 - 6 * i) & 0x3f) as usize] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER_KEY: &str = "abcdefghijklmnopqrstuv";
    const FILE_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789_-ABCDE";

    fn plain(text: &str) -> Link {
        match parse(text).unwrap_or_else(|e| panic!("{text}: {e}")) {
            Parsed::Plain(link) => link,
            Parsed::Protected(_) => panic!("{text}: protected"),
        }
    }

    #[test]
    fn every_known_link_form_becomes_the_canonical_link() {
        let folder = format!("https://mega.nz/folder/AbCd-_12#{FOLDER_KEY}");
        let file = format!("https://mega.nz/file/AbCd-_12#{FILE_KEY}");
        for (text, canonical) in [
            (
                format!("https://mega.nz/folder/AbCd-_12#{FOLDER_KEY}"),
                &folder,
            ),
            (
                format!("https://mega.nz/folder/AbCd-_12?utm_source=x#{FOLDER_KEY}=="),
                &folder,
            ),
            (
                format!("  <HTTPS://WWW.MEGA.NZ/folder/AbCd-_12/#{FOLDER_KEY}>\n"),
                &folder,
            ),
            (
                format!("http://mega.co.nz/#F!AbCd-_12!{FOLDER_KEY}"),
                &folder,
            ),
            (format!("mega.nz/#F!AbCd-_12!{FOLDER_KEY}"), &folder),
            (
                format!("https://mega.nz/folder/AbCd-_12!{FOLDER_KEY}"),
                &folder,
            ),
            (format!("https://mega.nz/file/AbCd-_12#{FILE_KEY}"), &file),
            (format!("https://mega.nz/embed/AbCd-_12#{FILE_KEY}"), &file),
            (format!("https://mega.nz/embed#!AbCd-_12!{FILE_KEY}"), &file),
            (format!("https://mega.nz/#!AbCd-_12!{FILE_KEY}"), &file),
            (format!("https://mega.co.nz/#!AbCd-_12!{FILE_KEY}"), &file),
        ] {
            let link = plain(&text);
            assert_eq!(link.canonical().unwrap().as_str(), canonical, "{text}");
            assert_eq!(link.item, None, "{text}");
        }
    }

    #[test]
    fn links_to_an_item_inside_a_folder_keep_the_item() {
        for text in [
            format!("https://mega.nz/folder/AbCd-_12#{FOLDER_KEY}/file/AAAAAAAA"),
            format!("https://mega.nz/folder/AbCd-_12#{FOLDER_KEY}/folder/AAAAAAAA"),
            format!("https://mega.nz/#F!AbCd-_12!{FOLDER_KEY}!AAAAAAAA"),
            format!("https://mega.nz/#F!AbCd-_12!{FOLDER_KEY}?AAAAAAAA"),
        ] {
            let link = plain(&text);
            assert_eq!(link.kind, Kind::Folder);
            assert_eq!(link.item, Some(0), "{text}");
        }
    }

    #[test]
    fn node_handles_decode_like_the_sdk() {
        // Base64 "AQIDBAUG" is bytes 01 02 03 04 05 06, stored little-endian.
        assert_eq!(node_handle("AQIDBAUG").unwrap(), 0x0605_0403_0201);
        assert_eq!(node_handle("________").unwrap(), 0xffff_ffff_ffff);
        for handle in [0, 0x0605_0403_0201, 0xffff_ffff_ffff, 0x1234_5678_9abc] {
            assert_eq!(node_handle(&encode_handle(handle)).unwrap(), handle);
        }
        assert_eq!(encode_handle(0x0605_0403_0201), "AQIDBAUG");
    }

    #[test]
    fn a_missing_key_can_be_entered_separately() {
        let mut link = plain("https://mega.nz/folder/AbCd-_12");
        assert!(link.missing_key());
        assert!(link.canonical().is_err());
        assert!(link.set_key("short").is_err());
        link.set_key(&format!(" #{FOLDER_KEY}\n")).unwrap();
        assert!(!link.missing_key());
        assert!(plain("https://mega.nz/#!AbCd-_12").missing_key());
        assert!(plain("https://mega.nz/file/AbCd-_12#").missing_key());
    }

    #[test]
    fn decrypted_folder_links_drop_the_sdk_buffer_tail() {
        let link = parse_decrypted(&format!("https://mega.nz/folder/AbCd-_12#{FILE_KEY}")).unwrap();
        assert_eq!(
            link.canonical().unwrap().as_str(),
            format!("https://mega.nz/folder/AbCd-_12#{}", &FILE_KEY[..22])
        );
        let link = parse_decrypted(&format!("https://mega.nz/#!AbCd-_12!{FILE_KEY}")).unwrap();
        assert_eq!(link.kind, Kind::File);
        assert!(parse_decrypted("https://mega.nz/file/AbCd-_12").is_err());
    }

    #[test]
    fn password_links_are_kept_for_decryption() {
        match parse("https://mega.nz/#P!AgEaBcD-_").unwrap() {
            Parsed::Protected(link) => assert_eq!(link.as_str(), "https://mega.nz/#P!AgEaBcD-_"),
            Parsed::Plain(_) => panic!("plain"),
        }
    }

    #[test]
    fn other_text_is_rejected() {
        for text in [
            "https://mega.nz/",
            "https://mega.nz/folder/short#key",
            "https://mega.nz/file/synthetic#secretpart",
            &format!("https://mega.nz/folder/AbCd-_12/file/AAAAAAAA#{FOLDER_KEY}"),
            &format!("https://mega.nz/folder/AbCd-_12#{FOLDER_KEY}/file/short"),
            &format!("https://mega.nz/folder/AbCd-_12#{FOLDER_KEY}/other/AAAAAAAA"),
            &format!("https://mega.nz/file/AbCd-_12#{FILE_KEY}/file/AAAAAAAA"),
            &format!("https://mega.nz/folder/AbCd-_12#{FILE_KEY}"),
            &format!("https://mega.nz/folder/AbCd-_12#{FOLDER_KEY}\n/x"),
            &format!("https://mega.nzx/folder/AbCd-_12#{FOLDER_KEY}"),
            &format!("https://example.com/folder/AbCd-_12#{FOLDER_KEY}"),
            "https://mega.nz/chat/AbCd-_12#abc",
            "https://mega.nz/#P!",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
        assert!(
            parse("https://mega.nz/collection/AbCd-_12#abc")
                .is_err_and(|e| e.to_string().contains("Album"))
        );
        assert!(!recognized("/mega.nz/folder"));
        assert!(!recognized("mega.nzfolder"));
        assert!(recognized("mega.nz/file/x"));
    }
}
