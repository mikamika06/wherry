use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub url: Option<String>,
    pub local: Option<PathBuf>,
    pub site: Option<String>,
    pub config_dir: Option<PathBuf>,
    pub help: bool,
    pub version: bool,
}

pub const USAGE: &str = "Usage: wherry [URL] [--local DIR] [--site NAME] [--config-dir DIR]

  URL               connect at start, e.g. sftp://user@host:2222/path or s3+http://key@host:9000/bucket
  --local DIR       open DIR in the local pane
  --site NAME       connect to the saved site NAME
  --config-dir DIR  keep settings, sites and trusted keys in DIR
  --help            show this text
  --version         show the version";

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
    let mut out = Args::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it.next().ok_or_else(|| format!("{name} needs a value")),
            }
        };
        match flag.as_str() {
            "--local" => out.local = Some(PathBuf::from(value("--local")?)),
            "--site" => out.site = Some(value("--site")?),
            "--config-dir" => out.config_dir = Some(PathBuf::from(value("--config-dir")?)),
            "-h" | "--help" => out.help = true,
            "-V" | "--version" => out.version = true,
            f if f.starts_with('-') => return Err(format!("unknown option {f}")),
            _ => {
                if out.url.is_some() {
                    return Err(format!("unexpected argument {a}"));
                }
                out.url = Some(a);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Result<Args, String> {
        parse(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses() {
        assert_eq!(p(&[]).unwrap(), Args::default());
        let a = p(&["sftp://u@h/x", "--local", "/tmp", "--config-dir=/c"]).unwrap();
        assert_eq!(a.url.as_deref(), Some("sftp://u@h/x"));
        assert_eq!(a.local, Some(PathBuf::from("/tmp")));
        assert_eq!(a.config_dir, Some(PathBuf::from("/c")));
        assert_eq!(p(&["--site", "Work server"]).unwrap().site.as_deref(), Some("Work server"));
        assert!(p(&["--site"]).is_err());
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["a", "b"]).is_err());
        assert!(p(&["--help"]).unwrap().help);
        assert!(p(&["-V"]).unwrap().version);
    }
}
