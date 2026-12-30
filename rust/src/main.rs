//! The igcz command line tool: the same commands, messages and exit codes as the Zig one.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rayon::prelude::*;

const USAGE: &str = "\
usage:
  igcz encode <in.igc> <out.igcz>
  igcz decode <in.igcz> <out.igc>
                                   for both, `-` reads the standard input or writes the standard output
  igcz decode <folder> <out folder>
                                   same tree with every .igcz decoded to .igc, other files copied
  igcz check <file or folder>...   round trip every file (.igc, or .gz holding an .igc),
                                   then print sizes and speed
";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let command = args.get(1).and_then(|c| c.to_str()).unwrap_or("");

    if args.len() == 4 && command == "decode" && args[2] != "-" && Path::new(&args[2]).is_dir() {
        let (input, output) = (Path::new(&args[2]), Path::new(&args[3]));
        let mut log = io::stderr();
        return match decode_folder(input, output, &mut log) {
            Ok(totals) => {
                eprintln!("{} decoded, {} copied, {} failed", totals.decoded, totals.copied, totals.failed);
                exit_code(totals.failed > 0)
            }
            Err(err) => {
                eprintln!("ERROR {} to {}: {err}", input.display(), output.display());
                ExitCode::from(1)
            }
        };
    }
    if args.len() == 4 && (command == "encode" || command == "decode") {
        let (input, output) = (Path::new(&args[2]), Path::new(&args[3]));
        return match convert(command == "encode", input, output) {
            Ok(()) => ExitCode::SUCCESS,
            Err((path, err)) => {
                eprintln!("ERROR {}: {err}", path.display());
                ExitCode::from(1)
            }
        };
    }
    if args.len() >= 3 && command == "check" {
        let mut stats = Stats::default();
        for path in &args[2..] {
            if let Err(err) = check_path(Path::new(path), &mut stats) {
                eprintln!("ERROR {}: {err}", Path::new(path).display());
                return ExitCode::from(1);
            }
        }
        stats.print();
        return exit_code(stats.failed > 0);
    }
    eprint!("{USAGE}");
    ExitCode::from(2)
}

fn exit_code(failed: bool) -> ExitCode {
    if failed { ExitCode::from(1) } else { ExitCode::SUCCESS }
}

/// What can go wrong with one file or one folder. The names are the ones of the Zig tool.
#[derive(Debug)]
enum Error {
    Io(io::Error),
    Encode(igcz::EncodeError),
    Decode(igcz::DecodeError),
    OutputInsideInput,
    OutputOverwritesInput,
    SameNameAsDecodedFile,
    NotAFile,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(err) => err.fmt(f),
            Error::Encode(err) => err.fmt(f),
            Error::Decode(err) => err.fmt(f),
            other => fmt::Debug::fmt(other, f),
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

impl From<igcz::DecodeError> for Error {
    fn from(err: igcz::DecodeError) -> Self {
        Error::Decode(err)
    }
}

/// Encodes or decodes one file. An error comes with the path it is about.
fn convert<'a>(encode: bool, input: &'a Path, output: &'a Path) -> Result<(), (&'a Path, Error)> {
    let dash = Path::new("-");
    let data = if input == dash {
        let mut data = Vec::new();
        io::stdin().lock().read_to_end(&mut data).map(|_| data)
    } else {
        fs::read(input)
    }
    .map_err(|err| (input, err.into()))?;
    let converted = if encode {
        igcz::encode(&data).map_err(|err| (input, Error::Encode(err)))?
    } else {
        igcz::decode(&data).map_err(|err| (input, Error::Decode(err)))?
    };
    if output == dash {
        let mut out = io::stdout().lock();
        out.write_all(&converted).and_then(|()| out.flush())
    } else {
        fs::write(output, converted)
    }
    .map_err(|err| (output, err.into()))
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Totals {
    decoded: usize,
    copied: usize,
    failed: usize,
}

/// Recreates the tree of `in_path` in `out_path` with every .igcz decoded, on all processors.
/// Failures are written to `log` and do not stop the other files.
fn decode_folder(in_path: &Path, out_path: &Path, log: &mut (dyn Write + Send)) -> Result<Totals, Error> {
    // Fails here, before anything is created, when the input cannot be listed.
    fs::read_dir(in_path)?;
    check_separate(in_path, out_path)?;
    fs::create_dir_all(out_path)?;

    let job = FolderJob {
        input: in_path,
        output: out_path,
        log: Mutex::new(log),
        decoded: AtomicUsize::new(0),
        copied: AtomicUsize::new(0),
        failed: AtomicUsize::new(0),
    };
    // Only the names are held for the whole run: about 10 MB for 200,000 files.
    let paths = job.list()?;
    paths.par_iter().for_each(|path| job.work(path));
    Ok(Totals { decoded: job.decoded.into_inner(), copied: job.copied.into_inner(), failed: job.failed.into_inner() })
}

/// Refuses folders where writing the output would add to or overwrite the input.
fn check_separate(in_path: &Path, out_path: &Path) -> Result<(), Error> {
    let in_real = real_path(in_path)?;
    let out_real = real_path(out_path)?;
    if out_real.starts_with(&in_real) {
        return Err(Error::OutputInsideInput);
    }
    // `decode a/b a` writes a/b/b/x to a/b/x: only a problem when the input has that b/b folder.
    if let Ok(rest) = in_real.strip_prefix(&out_real)
        && in_path.join(rest).exists()
    {
        return Err(Error::OutputOverwritesInput);
    }
    Ok(())
}

/// The real path of a folder. If it does not exist yet, found from its closest existing parent.
fn real_path(path: &Path) -> io::Result<PathBuf> {
    let mut existing = Some(path);
    while let Some(folder) = existing {
        // "" is the parent of a relative name: the current folder.
        let lookup = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
        match fs::canonicalize(lookup) {
            Ok(real) => {
                let rest = path.strip_prefix(folder).unwrap_or(Path::new(""));
                return Ok(resolve(&real.join(rest)));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => existing = folder.parent(),
            Err(err) => return Err(err),
        }
    }
    Ok(resolve(&fs::canonicalize(".")?.join(path)))
}

/// Removes the "." and ".." of a path without looking at the disk.
fn resolve(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved
}

struct FolderJob<'a> {
    input: &'a Path,
    output: &'a Path,
    log: Mutex<&'a mut (dyn Write + Send)>,
    decoded: AtomicUsize,
    copied: AtomicUsize,
    failed: AtomicUsize,
}

impl FolderJob<'_> {
    /// Finds every file to process and creates the folders they go to. Paths are relative to the input.
    fn list(&self) -> Result<Vec<PathBuf>, Error> {
        let mut paths = Vec::new();
        let mut folders = vec![PathBuf::new()];
        while let Some(folder) = folders.pop() {
            if let Err(err) = self.list_folder(&folder, &mut folders, &mut paths) {
                if folder.as_os_str().is_empty() {
                    return Err(err.into());
                }
                self.fail(&folder, &err.into());
            }
        }
        Ok(paths)
    }

    fn list_folder(&self, folder: &Path, folders: &mut Vec<PathBuf>, paths: &mut Vec<PathBuf>) -> io::Result<()> {
        for entry in fs::read_dir(self.input.join(folder))? {
            let entry = entry?;
            let path = folder.join(entry.file_name());
            match entry_kind(&entry) {
                Ok(Kind::File) => paths.push(path),
                Ok(Kind::Folder) => match fs::create_dir_all(self.output.join(&path)) {
                    Ok(()) => folders.push(path),
                    Err(err) => self.fail(&path, &err.into()),
                },
                Ok(Kind::Other) => self.fail(&path, &Error::NotAFile),
                Err(err) => self.fail(&path, &err.into()),
            }
        }
        Ok(())
    }

    fn work(&self, path: &Path) {
        let (result, counter) = if has_extension(path, "igcz") {
            (self.decode(path), &self.decoded)
        } else {
            (self.copy(path), &self.copied)
        };
        match result {
            Ok(()) => count(counter),
            Err(err) => self.fail(path, &err),
        }
    }

    fn decode(&self, path: &Path) -> Result<(), Error> {
        let input = fs::read(self.input.join(path))?;
        let output = igcz::decode(&input)?;
        let out_path = self.output.join(without_last_letter(path));
        fs::write(&out_path, output).inspect_err(|_| {
            let _ = fs::remove_file(&out_path); // no half-written flight on a full disk
        })?;
        Ok(())
    }

    fn copy(&self, path: &Path) -> Result<(), Error> {
        if has_extension(path, "igc") {
            // x.igc next to x.igcz: both would be written to x.igc.
            let mut igcz_path = self.input.join(path).into_os_string();
            igcz_path.push("z");
            if Path::new(&igcz_path).is_file() {
                return Err(Error::SameNameAsDecodedFile);
            }
        }
        fs::copy(self.input.join(path), self.output.join(path))?;
        Ok(())
    }

    fn fail(&self, path: &Path, err: &Error) {
        count(&self.failed);
        let mut log = self.log.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = writeln!(log, "ERROR {}: {err}", path.display());
        let _ = log.flush();
    }
}

fn count(counter: &AtomicUsize) {
    counter.fetch_add(1, Ordering::Relaxed);
}

enum Kind {
    File,
    Folder,
    Other,
}

/// Links to files count as files. Links to folders are not followed: they may loop.
fn entry_kind(entry: &fs::DirEntry) -> io::Result<Kind> {
    let kind = entry.file_type()?;
    if kind.is_dir() {
        return Ok(Kind::Folder);
    }
    if kind.is_file() || (kind.is_symlink() && fs::metadata(entry.path())?.is_file()) {
        return Ok(Kind::File);
    }
    Ok(Kind::Other)
}

/// Whether the name ends with "." and `extension`, whatever the case (".igcz" alone counts).
fn has_extension(path: &Path, extension: &str) -> bool {
    let name = path.file_name().map(|n| n.as_encoded_bytes()).unwrap_or_default();
    let dot = name.len().wrapping_sub(extension.len() + 1);
    name.len() > extension.len() && name[dot] == b'.' && name[dot + 1..].eq_ignore_ascii_case(extension.as_bytes())
}

/// x.igcz to x.igc, whatever the case. The last letter is known to be a "z" or a "Z".
fn without_last_letter(path: &Path) -> PathBuf {
    let bytes = path.as_os_str().as_encoded_bytes();
    // SAFETY: the bytes come from an OsStr and end with an ASCII letter, so what is left is
    // still a valid OsStr encoding.
    let shorter = unsafe { std::ffi::OsStr::from_encoded_bytes_unchecked(&bytes[..bytes.len() - 1]) };
    PathBuf::from(shorter)
}

#[derive(Default)]
struct Stats {
    ok: usize,
    refused: usize,
    failed: usize,
    igc_bytes: u64,
    igcz_bytes: u64,
    encode_time: Duration,
    decode_time: Duration,
}

impl Stats {
    fn print(&self) {
        let mb = self.igc_bytes as f64 / 1e6;
        let seconds = |time: Duration| time.as_secs_f64().max(1e-9);
        eprintln!("{} converted, {} refused, {} failed", self.ok, self.refused, self.failed);
        eprintln!("IGC  {mb:.2} MB");
        eprintln!(
            "IGCZ {:.2} MB ({:.1}x smaller)",
            self.igcz_bytes as f64 / 1e6,
            self.igc_bytes as f64 / (self.igcz_bytes as f64).max(1.0)
        );
        eprintln!(
            "encode {:.1} MB of IGC per second, decode {:.1} MB per second (one thread)",
            mb / seconds(self.encode_time),
            mb / seconds(self.decode_time)
        );
    }
}

/// Checks a file, or every file of a folder (not the folders inside it).
fn check_path(path: &Path, stats: &mut Stats) -> io::Result<()> {
    if !fs::metadata(path)?.is_dir() {
        check(path, &path.to_string_lossy(), stats);
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            check(&entry.path(), &entry.file_name().to_string_lossy(), stats);
        }
    }
    Ok(())
}

/// Encodes then decodes one file, and checks it comes back byte for byte.
fn check(path: &Path, name: &str, stats: &mut Stats) {
    let raw = match read_flight(path) {
        Ok(raw) => raw,
        Err(err) => {
            stats.failed += 1;
            eprintln!("UNREADABLE {name}: {err}");
            return;
        }
    };

    let t0 = Instant::now();
    let encoded = match igcz::encode(&raw) {
        Ok(encoded) => encoded,
        Err(err) => {
            let refused = err == igcz::EncodeError::MidnightRollover;
            if refused {
                stats.refused += 1;
            } else {
                stats.failed += 1;
            }
            eprintln!("{} {name}: {err}", if refused { "REFUSED" } else { "FAILED" });
            return;
        }
    };
    let t1 = Instant::now();
    let decoded = match igcz::decode(&encoded) {
        Ok(decoded) => decoded,
        Err(err) => {
            stats.failed += 1;
            eprintln!("FAILED {name}: decode {err}");
            return;
        }
    };
    let t2 = Instant::now();

    if decoded != raw {
        stats.failed += 1;
        eprintln!("FAILED {name}: decoded file differs from the original");
        return;
    }
    stats.ok += 1;
    stats.igc_bytes += raw.len() as u64;
    stats.igcz_bytes += encoded.len() as u64;
    stats.encode_time += t1 - t0;
    stats.decode_time += t2 - t1;
}

fn read_flight(path: &Path) -> io::Result<Vec<u8>> {
    let data = fs::read(path)?;
    if !path.as_os_str().as_encoded_bytes().ends_with(b".gz") {
        return Ok(data);
    }
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&data[..]).read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder for one test, removed at the end.
    struct Tmp(PathBuf);

    impl Tmp {
        fn new(name: &str) -> Tmp {
            let dir = std::env::temp_dir().join(format!("igcz-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Tmp(dir)
        }

        fn path(&self, path: &str) -> PathBuf {
            self.0.join(path)
        }

        fn write(&self, path: &str, data: &[u8]) {
            let path = self.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }

        fn write_igcz(&self, path: &str, igc: &str) {
            self.write(path, &igcz::encode(igc.as_bytes()).unwrap());
        }

        fn expect_file(&self, path: &str, expected: &str) {
            assert_eq!(String::from_utf8_lossy(&fs::read(self.path(path)).unwrap()), expected, "{path}");
        }

        fn expect_missing(&self, path: &str) {
            assert!(!self.path(path).exists(), "{path}");
        }

        /// Runs `decode_folder` on paths relative to the folder. Gives the totals and the log.
        fn decode_folder(&self, in_path: &str, out_path: &str) -> (Result<Totals, Error>, String) {
            let mut log: Vec<u8> = Vec::new();
            let totals = decode_folder(&self.path(in_path), &self.path(out_path), &mut log);
            (totals, String::from_utf8(log).unwrap())
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn totals(decoded: usize, copied: usize, failed: usize) -> Totals {
        Totals { decoded, copied, failed }
    }

    #[test]
    fn decode_a_folder() {
        let tmp = Tmp::new("folder");
        // Enough files for several threads to work at the same time.
        for i in 0..200 {
            let igc = format!("B1159204549164N00614910EA01170{i:05}\r\n");
            tmp.write_igcz(&format!("in/flights/{}/{i}.igcz", 2000 + i % 20), &igc);
        }
        tmp.write_igcz("in/a/b/c/deep.igcz", "HFDTE130621\nB1159204549164N00614910EA0117001308\n");
        tmp.write_igcz("in/UPPER.IGCZ", "AXXX\n");
        tmp.write("in/README.txt", b"not a flight\n");
        tmp.write("in/a/plain.igc", b"AXXX already decoded\n");
        fs::create_dir_all(tmp.path("in/empty")).unwrap();
        tmp.write("in/a/b/corrupt.igcz", &[b'I', b'G', b'C', b'Z', igcz::VERSION, 0x00, 0xFF]);
        tmp.write("in/a/not-igcz.igcz", b"hello");

        let (result, log) = tmp.decode_folder("in", "new/out");
        assert_eq!(result.unwrap(), totals(202, 2, 2));

        for i in 0..200 {
            let igc = format!("B1159204549164N00614910EA01170{i:05}\r\n");
            tmp.expect_file(&format!("new/out/flights/{}/{i}.igc", 2000 + i % 20), &igc);
        }
        tmp.expect_file("new/out/a/b/c/deep.igc", "HFDTE130621\nB1159204549164N00614910EA0117001308\n");
        tmp.expect_file("new/out/UPPER.IGC", "AXXX\n");
        tmp.expect_file("new/out/README.txt", "not a flight\n");
        tmp.expect_file("new/out/a/plain.igc", "AXXX already decoded\n");
        assert!(tmp.path("new/out/empty").is_dir());
        tmp.expect_missing("new/out/a/b/corrupt.igc");
        tmp.expect_missing("new/out/a/b/c/deep.igcz");

        let sep = std::path::MAIN_SEPARATOR;
        assert!(log.contains(&format!("ERROR a{sep}b{sep}corrupt.igcz: Corrupt\n")), "{log}");
        assert!(log.contains("not-igcz.igcz: NotIgcz\n"), "{log}");
    }

    #[test]
    fn decoding_a_folder_into_itself_is_refused() {
        let tmp = Tmp::new("itself");
        tmp.write_igcz("in/x.igcz", "AXXX\n");

        for out_path in ["in", "in/", "./in", "in/out", "in/new/out", "new/../in/out"] {
            let (result, _) = tmp.decode_folder("in", out_path);
            assert!(matches!(result, Err(Error::OutputInsideInput)), "{out_path}: {result:?}");
        }
        let (result, _) = tmp.decode_folder(".", "out");
        assert!(matches!(result, Err(Error::OutputInsideInput)), "{result:?}");
        tmp.expect_missing("in/out");
        tmp.expect_missing("in/new");

        // Same first letters, but not inside.
        let (result, _) = tmp.decode_folder("in", "in-decoded");
        assert_eq!(result.unwrap(), totals(1, 0, 0));
    }

    #[test]
    fn decoding_a_folder_into_its_parent() {
        let tmp = Tmp::new("parent");
        tmp.write_igcz("in/2020/x.igcz", "AXXX\n");
        tmp.decode_folder("in", ".").0.unwrap();
        tmp.expect_file("2020/x.igc", "AXXX\n");

        // in/in/note would overwrite in/note.
        tmp.write("in/note", b"outer");
        tmp.write("in/in/note", b"inner");
        let (result, _) = tmp.decode_folder("in", ".");
        assert!(matches!(result, Err(Error::OutputOverwritesInput)), "{result:?}");
        tmp.expect_file("in/note", "outer");
    }

    #[test]
    fn igc_next_to_igcz_is_reported_not_overwritten() {
        let tmp = Tmp::new("same-name");
        tmp.write_igcz("in/x.igcz", "AXXX decoded\n");
        tmp.write("in/x.igc", b"AXXX other\n");
        let (result, log) = tmp.decode_folder("in", "out");
        assert_eq!(result.unwrap(), totals(1, 0, 1));
        assert_eq!(log, "ERROR x.igc: SameNameAsDecodedFile\n");
        tmp.expect_file("out/x.igc", "AXXX decoded\n");
    }

    #[test]
    fn a_damaged_file_cannot_take_all_the_memory() {
        let tmp = Tmp::new("memory");
        let encoded = igcz::encode(b"B1159204549164N00614910EA0117001308\n").unwrap();
        // The fix count (1, so 0x02 as a varint) comes right after the deflated text, before "no invalid fixes".
        let at = encoded.windows(2).rposition(|w| w == [0x02, 0x00]).unwrap();
        let damaged = [&encoded[..at], &[0xFE, 0xFF, 0xFF, 0xFF, 0x7F], &encoded[at + 1..]].concat();
        tmp.write("in/huge.igcz", &damaged);
        let (result, log) = tmp.decode_folder("in", "out");
        assert_eq!(result.unwrap(), totals(0, 0, 1));
        assert_eq!(log, "ERROR huge.igcz: OutOfMemory\n");
    }

    #[cfg(unix)]
    #[test]
    fn links_to_folders_are_not_followed() {
        let tmp = Tmp::new("links");
        tmp.write_igcz("in/x.igcz", "AXXX\n");
        std::os::unix::fs::symlink(tmp.path("in"), tmp.path("in/loop")).unwrap();
        std::os::unix::fs::symlink(tmp.path("in/x.igcz"), tmp.path("in/link.igcz")).unwrap();
        let (result, log) = tmp.decode_folder("in", "out");
        assert_eq!(result.unwrap(), totals(2, 0, 1));
        assert_eq!(log, "ERROR loop: NotAFile\n");
        tmp.expect_file("out/link.igc", "AXXX\n");
    }

    #[test]
    fn extensions() {
        assert!(has_extension(Path::new("a/x.igcz"), "igcz"));
        assert!(has_extension(Path::new("X.IgCz"), "igcz"));
        assert!(has_extension(Path::new(".igcz"), "igcz"));
        assert!(!has_extension(Path::new("igcz"), "igcz"));
        assert!(!has_extension(Path::new("x.igc"), "igcz"));
        assert!(!has_extension(Path::new("x.igcz"), "igc"));
        assert_eq!(without_last_letter(Path::new("a/X.IGCZ")), Path::new("a/X.IGC"));
    }
}
