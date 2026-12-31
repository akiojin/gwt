//! Pictures as the mark of a project (project-per-browser-tab FR-046).
//!
//! A page draws the chosen picture into a small PNG and sends that. gwt draws
//! it once more, so what it keeps and serves is its own PNG and never the file
//! it came from. The pictures offered from a repository are read as Git
//! objects of its integration branch: nothing is checked out or fetched.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
    process::Stdio,
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use gwt_git::blob::{regular_tree_files, TreeBlobEntry};
use image::{codecs::png::PngDecoder, DynamicImage, ImageFormat, Limits};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Where the pictures are served. The name is made from the content, so what
/// an address leads to never changes.
pub const ROUTE: &str = "/project-pictures/{name}";
const ADDRESS: &str = "/project-pictures/";
const MAX_SIDE: u32 = 256;
const MAX_PNG_BYTES: usize = 512 * 1024;

/// One picture of the repository that may stand for the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepositoryPicture {
    pub path: String,
    /// Its content, as a `data:` address.
    pub data: String,
}

pub fn directory() -> PathBuf {
    gwt_core::paths::gwt_home().join("project-pictures")
}

pub fn address(name: &str) -> String {
    format!("{ADDRESS}{name}")
}

fn is_name(name: &str) -> bool {
    name.strip_suffix(".png").is_some_and(|stem| {
        stem.len() == 32
            && stem
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// The file of a picture, for a name that can be one.
pub fn file(directory: &Path, name: &str) -> Option<PathBuf> {
    is_name(name).then(|| directory.join(name))
}

/// Keeps a picture a page drew (PNG, Base64) and returns its name.
pub fn keep(directory: &Path, png: &str) -> Result<String, String> {
    const UNREADABLE: &str = "gwt could not read this picture.";
    if png.len() > MAX_PNG_BYTES.div_ceil(3) * 4 {
        return Err("This picture is too large.".to_string());
    }
    let sent = STANDARD.decode(png).map_err(|_| UNREADABLE)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(4 * 1024 * 1024);
    let picture = PngDecoder::with_limits(Cursor::new(sent), limits)
        .and_then(DynamicImage::from_decoder)
        .map_err(|_| UNREADABLE)?
        .to_rgba8();
    if picture.width() != picture.height() {
        return Err("A mark is as wide as it is high.".to_string());
    }
    let mut drawn = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut drawn), ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    let name = format!("{}.png", &hex::encode(Sha256::digest(&drawn))[..32]);
    std::fs::create_dir_all(directory)
        .and_then(|()| gwt_core::atomic_file::write_atomic(&directory.join(&name), &drawn))
        .map_err(|error| format!("gwt could not keep this picture: {error}"))?;
    Ok(name)
}

/// Takes a picture away that no project uses any more. One that stays behind
/// does no harm.
pub fn forget(directory: &Path, name: &str) {
    if let Some(file) = file(directory, name) {
        let _ = std::fs::remove_file(file);
    }
}

const MAX_OFFERED: usize = 12;
const MAX_LOOKED_AT: usize = 400;
const MAX_FILE_BYTES: usize = 256 * 1024;

/// The pictures of the repository that look like its icon, the likeliest first.
/// A repository without a commit has none.
pub fn in_repository(project_root: &Path) -> Result<Vec<RepositoryPicture>, String> {
    let root =
        gwt_git::worktree::main_worktree_root(project_root).map_err(|error| error.to_string())?;
    let revision = gwt_git::known_integration_base_branch(&root).map_or_else(
        || "HEAD".to_string(),
        |branch| format!("refs/remotes/origin/{branch}"),
    );
    if git(&root, &["rev-parse", "--verify", "--quiet", &revision], &[])
        .is_none_or(|commit| commit.is_empty())
    {
        return Ok(Vec::new());
    }
    let mut likely: Vec<_> = regular_tree_files(&root, &revision, ".")
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter_map(|entry| Some((Likeness::of(&entry.path)?, entry)))
        .collect();
    likely.sort_by(|(a, x), (b, y)| (a, &x.path).cmp(&(b, &y.path)));
    likely.truncate(MAX_LOOKED_AT);
    let sizes = sizes(&root, likely.iter().map(|(_, entry)| entry));
    let offered = one_of_each(likely.into_iter().zip(sizes).filter_map(
        |((likeness, entry), size)| {
            size.filter(|size| (1..=MAX_FILE_BYTES).contains(size))
                .map(|size| (likeness, entry, size))
        },
    ));
    Ok(offered
        .into_iter()
        .filter_map(|entry| {
            let content = git(&root, &["cat-file", "blob", &entry.oid], &[])?;
            let kind = kind_of(&content)?;
            Some(RepositoryPicture {
                data: format!("data:{kind};base64,{}", STANDARD.encode(content)),
                path: entry.path,
            })
        })
        .take(MAX_OFFERED)
        .collect())
}

/// How much a file looks like the icon of the project; the least comes first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Likeness {
    name: u8,
    depth: usize,
    /// The files that differ only in size or format show one picture.
    group: String,
    format: u8,
}

impl Likeness {
    fn of(path: &str) -> Option<Self> {
        const NOT_ITS_OWN: [&str; 12] = [
            "node_modules",
            "vendor",
            "third_party",
            "third-party",
            "pods",
            "test",
            "tests",
            "__tests__",
            "testdata",
            "fixtures",
            "examples",
            "target",
        ];
        let path = path.to_lowercase();
        let (folder, file) = path.rsplit_once('/').unwrap_or(("", &path));
        let (stem, extension) = file.rsplit_once('.')?;
        let format = ["svg", "png", "webp", "jpg", "jpeg", "ico", "gif"]
            .iter()
            .position(|known| *known == extension)? as u8;
        let folders: Vec<_> = folder.split('/').filter(|name| !name.is_empty()).collect();
        if folders
            .iter()
            .any(|name| name.starts_with('.') || NOT_ITS_OWN.contains(name))
        {
            return None;
        }
        // "icon-128x128@2x" and "icon_512" are "icon".
        let base = stem.trim_end_matches(|c: char| c.is_ascii_digit() || "x@-_ .".contains(c));
        let icon_set = folders
            .last()
            .is_some_and(|name| name.ends_with(".appiconset") || name.ends_with(".iconset"));
        let name = match base {
            "icon" | "appicon" | "app-icon" | "app_icon" => 0,
            "favicon" | "logo" | "apple-touch-icon" | "android-chrome" | "ic_launcher" => 1,
            _ if icon_set => 1,
            "" if folders
                .last()
                .is_some_and(|name| matches!(*name, "icon" | "icons")) =>
            {
                2
            }
            _ if [
                "icon-",
                "icon_",
                "favicon-",
                "logo-",
                "logo_",
                "appicon-",
                "app-icon-",
            ]
            .iter()
            .any(|start| base.starts_with(start))
                || ["-icon", "_icon", "-logo", "_logo"]
                    .iter()
                    .any(|end| base.ends_with(end)) =>
            {
                3
            }
            _ => return None,
        };
        Some(Self {
            name,
            depth: folders.len(),
            group: if icon_set {
                folder.to_string()
            } else {
                format!("{folder}/{base}")
            },
            format,
        })
    }
}

/// Of the files that show one picture, the one that draws best: an SVG, or the
/// largest of the best format.
fn one_of_each(
    files: impl Iterator<Item = (Likeness, TreeBlobEntry, usize)>,
) -> Vec<TreeBlobEntry> {
    let mut chosen: Vec<(Likeness, TreeBlobEntry, usize)> = Vec::new();
    for (likeness, entry, size) in files {
        if let Some(kept) = chosen
            .iter_mut()
            .find(|(kept, other, _)| kept.group == likeness.group || other.oid == entry.oid)
        {
            if kept.0.group == likeness.group
                && (likeness.format, usize::MAX - size) < (kept.0.format, usize::MAX - kept.2)
            {
                *kept = (likeness, entry, size);
            }
        } else {
            chosen.push((likeness, entry, size));
        }
    }
    chosen.into_iter().map(|(_, entry, _)| entry).collect()
}

/// The kind of picture the content is; a Git LFS pointer, for one, is none.
pub(crate) fn kind_of(content: &[u8]) -> Option<&'static str> {
    match content {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [0, 0, 1, 0, ..] => Some("image/x-icon"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => {
            let start = String::from_utf8_lossy(&content[..content.len().min(4096)]);
            let start = start.trim_start_matches('\u{feff}').trim_start();
            (start.starts_with('<') && start.contains("<svg")).then_some("image/svg+xml")
        }
    }
}

/// The size of each file; none for an object this clone does not have.
fn sizes<'a>(root: &Path, entries: impl Iterator<Item = &'a TreeBlobEntry>) -> Vec<Option<usize>> {
    let oids: String = entries.map(|entry| format!("{}\n", entry.oid)).collect();
    if oids.is_empty() {
        return Vec::new();
    }
    let answer = git(
        root,
        &["cat-file", "--batch-check=%(objectsize)"],
        oids.as_bytes(),
    )
    .unwrap_or_default();
    String::from_utf8_lossy(&answer)
        .lines()
        .map(|line| line.parse().ok())
        .collect()
}

/// Reads this clone alone: an object it does not have is not fetched.
fn git(root: &Path, args: &[&str], input: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write;
    let mut child = gwt_core::process::hidden_command("git")
        .args(args)
        .env("GIT_NO_LAZY_FETCH", "1")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    // Git answers while it still reads, so both sides move at the same time.
    let (written, output) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output();
        (writer.join(), output)
    });
    let output = output.ok()?;
    (output.status.success() && matches!(written, Ok(Ok(())))).then_some(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(width, height, image::Rgba([10, 120, 200, 255]))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn a_picture_is_drawn_again_and_kept_under_a_name_of_its_own() {
        let home = tempfile::tempdir().unwrap();
        let mut sent = png(128, 128);
        // A text chunk is dropped with everything else that is not a pixel.
        let clean = keep(home.path(), &STANDARD.encode(&sent)).unwrap();
        let chunk = {
            let (kind, body) = (b"tEXt", b"Comment\0where it was made");
            let mut chunk = (body.len() as u32).to_be_bytes().to_vec();
            chunk.extend_from_slice(kind);
            chunk.extend_from_slice(body);
            let mut crc = !0u32;
            for byte in kind.iter().chain(body.iter()) {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xedb8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            chunk.extend_from_slice(&(!crc).to_be_bytes());
            chunk
        };
        sent.splice(33..33, chunk);
        assert_eq!(keep(home.path(), &STANDARD.encode(&sent)).unwrap(), clean);
        let kept = std::fs::read(file(home.path(), &clean).unwrap()).unwrap();
        assert_eq!(kind_of(&kept), Some("image/png"));
        assert!(!kept.windows(4).any(|part| part == b"tEXt"));
        forget(home.path(), &clean);
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_is_not_a_small_square_png_is_refused() {
        let home = tempfile::tempdir().unwrap();
        for refused in [
            "not base64!".to_string(),
            STANDARD.encode(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            STANDARD.encode(png(512, 512)),
            STANDARD.encode(png(64, 32)),
            "A".repeat(MAX_PNG_BYTES * 2),
        ] {
            assert!(keep(home.path(), &refused).is_err());
        }
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
        for outside in ["../config.toml", "x.png", "a/../../b.png", ""] {
            assert_eq!(file(home.path(), outside), None);
        }
    }

    #[test]
    fn the_icons_of_the_repository_are_offered() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let git = |args: &[&str]| {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "--quiet"]);
        assert_eq!(in_repository(root), Ok(Vec::new()), "no commit yet");
        let svg = b"<?xml version='1.0'?>\n<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec();
        for (path, content) in [
            ("app/icon.svg", svg.clone()),
            ("app/icon.png", png(8, 8)),
            ("assets/icons/icon-16x16.png", png(16, 16)),
            ("assets/icons/icon-128x128@2x.png", png(120, 120)),
            ("favicon.ico", b"\0\0\x01\0rest".to_vec()),
            ("ios/AppIcon.appiconset/one.png", png(3, 3)),
            ("ios/AppIcon.appiconset/two.png", png(90, 90)),
            (
                "logo.png",
                b"version https://git-lfs.github.com/spec/v1\n".to_vec(),
            ),
            ("docs/logo.png", vec![0x89; MAX_FILE_BYTES + 1]),
            ("node_modules/x/icon.png", png(9, 9)),
            ("src/iconic.png", png(5, 5)),
            ("notes.md", b"<svg".to_vec()),
        ] {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        git(&["add", "--all", "--force"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "x",
        ]);
        std::fs::write(root.join("icon.svg"), &svg).unwrap();
        let offered = in_repository(root).unwrap();
        assert_eq!(
            offered
                .iter()
                .map(|picture| picture.path.as_str())
                .collect::<Vec<_>>(),
            [
                "app/icon.svg",
                "assets/icons/icon-128x128@2x.png",
                "favicon.ico",
                "ios/AppIcon.appiconset/two.png",
            ]
        );
        assert!(offered[0].data.starts_with("data:image/svg+xml;base64,"));
        assert!(offered[1].data.starts_with("data:image/png;base64,"));
    }
}
