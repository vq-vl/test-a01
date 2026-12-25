use std::env;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use codenova_common::archive::create_tar_gz;
use codenova_common::crypto::{hex_encode, random_token_hex, sha256_file};
use codenova_common::trailer::write_installer_bundle;
use codenova_common::version::CODENOVA_VERSION;

const USAGE: &str = "\
Usage: codenova-packer --stub <path> --src-dir <dir> --out <path> [--version <ver>]

Options:
  --stub <path>       Path to compiled installer stub executable
  --src-dir <dir>     Directory to archive as payload.tar.gz
  --version <ver>     Version string written into 64-byte trailer (default: 1.0.0)
  --out <path>        Output self-extracting .run bundle path
  -h, --help          Show this help message
";

#[derive(Debug, PartialEq, Eq)]
struct Args {
    stub: PathBuf,
    src_dir: PathBuf,
    version: String,
    out: PathBuf,
}

struct TempPayloadFile {
    path: PathBuf,
}

impl TempPayloadFile {
    fn create() -> Result<Self, String> {
        let dir = env::temp_dir();
        let pid = std::process::id();
        for _ in 0..16 {
            let tok = random_token_hex(8).map_err(|e| format!("generating temp name: {e}"))?;
            let path = dir.join(format!(".codenova-payload-{pid}-{tok}.tar.gz"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Self { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("creating temp payload {path:?}: {e}")),
            }
        }
        Err("failed to allocate unique temp payload filename".to_string())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempPayloadFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn parse_args<I>(iter: I) -> Result<Option<Args>, String>
where
    I: IntoIterator<Item = String>,
{
    let mut stub: Option<PathBuf> = None;
    let mut src_dir: Option<PathBuf> = None;
    let mut version = CODENOVA_VERSION.to_string();
    let mut out: Option<PathBuf> = None;

    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--stub" => {
                let val = it.next().ok_or("--stub requires a path argument")?;
                stub = Some(PathBuf::from(val));
            }
            "--src-dir" => {
                let val = it.next().ok_or("--src-dir requires a directory argument")?;
                src_dir = Some(PathBuf::from(val));
            }
            "--version" => {
                let val = it.next().ok_or("--version requires a version string")?;
                version = val;
            }
            "--out" => {
                let val = it.next().ok_or("--out requires a path argument")?;
                out = Some(PathBuf::from(val));
            }
            other if other.starts_with("--stub=") => {
                stub = Some(PathBuf::from(&other["--stub=".len()..]));
            }
            other if other.starts_with("--src-dir=") => {
                src_dir = Some(PathBuf::from(&other["--src-dir=".len()..]));
            }
            other if other.starts_with("--version=") => {
                version = other["--version=".len()..].to_string();
            }
            other if other.starts_with("--out=") => {
                out = Some(PathBuf::from(&other["--out=".len()..]));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let stub = stub.ok_or("missing required flag: --stub <path>")?;
    let src_dir = src_dir.ok_or("missing required flag: --src-dir <dir>")?;
    let out = out.ok_or("missing required flag: --out <path>")?;

    Ok(Some(Args {
        stub,
        src_dir,
        version,
        out,
    }))
}

fn pack_bundle(args: &Args) -> Result<(), String> {
    let temp_payload = TempPayloadFile::create()?;
    let payload_size = create_tar_gz(&args.src_dir, temp_payload.path())
        .map_err(|e| format!("creating payload tar.gz: {e}"))?;
    let trailer = write_installer_bundle(&args.stub, temp_payload.path(), &args.version, &args.out)
        .map_err(|e| format!("writing installer bundle: {e}"))?;

    let bundle_size = fs::metadata(&args.out)
        .map_err(|e| format!("reading output metadata {:?}: {e}", args.out))?
        .len();
    let bundle_sha = sha256_file(&args.out)
        .map(|d| hex_encode(&d))
        .map_err(|e| format!("hashing output bundle: {e}"))?;

    println!("Packed CodeNova installer bundle:");
    println!("  output:         {}", args.out.display());
    println!("  version:        {}", trailer.version);
    println!("  payload_size:   {payload_size} bytes");
    println!("  payload_sha256: {}", trailer.sha256_hex());
    println!("  bundle_size:    {bundle_size} bytes");
    println!("  bundle_sha256:  {bundle_sha}");
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args(env::args().skip(1)) {
        Ok(Some(a)) => a,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(msg) => {
            eprintln!("error: {msg}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    match pack_bundle(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use codenova_common::trailer::read_and_verify_trailer;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn parse_args_handles_valid_and_invalid_inputs() {
        let parsed = parse_args([
            "--stub".into(),
            "stub_bin".into(),
            "--src-dir".into(),
            "stage".into(),
            "--version".into(),
            "1.2.3".into(),
            "--out".into(),
            "out.run".into(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(parsed.stub, PathBuf::from("stub_bin"));
        assert_eq!(parsed.src_dir, PathBuf::from("stage"));
        assert_eq!(parsed.version, "1.2.3");
        assert_eq!(parsed.out, PathBuf::from("out.run"));

        assert!(parse_args(["--help".into()]).unwrap().is_none());
        assert!(parse_args(["--unknown".into()]).is_err());
        assert!(parse_args(["--stub".into(), "only_stub".into()]).is_err());
        assert!(parse_args(["--stub".into()]).is_err());
    }

    #[test]
    fn pack_bundle_produces_verifiable_trailer() {
        let tmp = TempDir::new().unwrap();
        let stub = tmp.path().join("stub");
        let src = tmp.path().join("src");
        let out = tmp.path().join("dist/codenova-test.run");

        fs::write(&stub, b"STUB-HEADER-BYTES").unwrap();
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::write(src.join("bin/hello.txt"), b"hello payload").unwrap();

        let args = Args {
            stub,
            src_dir: src,
            version: "1.0.0".into(),
            out: out.clone(),
        };
        pack_bundle(&args).unwrap();

        let (trailer, stub_end) = read_and_verify_trailer(&out).unwrap();
        assert_eq!(stub_end, b"STUB-HEADER-BYTES".len() as u64);
        assert_eq!(trailer.version, "1.0.0");
        assert!(trailer.payload_size > 0);
    }
}
