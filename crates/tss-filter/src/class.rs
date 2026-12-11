//! File classes (plan, section 7.4): the groups a file falls in by its
//! extension, for the tree's type colouring, the info panel and the filter.

/// A group of file types drawn in one hue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileClass {
    Video,
    Image,
    Audio,
    Archive,
    Code,
    Document,
    Executable,
    Data,
    Cache,
    System,
    Other,
    Folder,
}

impl FileClass {
    /// Every class that a file can have, in legend order.
    pub const FILES: [FileClass; 11] = [
        FileClass::Video,
        FileClass::Image,
        FileClass::Audio,
        FileClass::Archive,
        FileClass::Code,
        FileClass::Document,
        FileClass::Executable,
        FileClass::Data,
        FileClass::Cache,
        FileClass::System,
        FileClass::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FileClass::Video => "video",
            FileClass::Image => "images",
            FileClass::Audio => "audio",
            FileClass::Archive => "archives",
            FileClass::Code => "code",
            FileClass::Document => "documents",
            FileClass::Executable => "programs",
            FileClass::Data => "data",
            FileClass::Cache => "caches",
            FileClass::System => "system",
            FileClass::Other => "other",
            FileClass::Folder => "folders",
        }
    }

    /// Classifies a file by the extension of its name.
    pub fn from_name(name: &[u8]) -> FileClass {
        if name.eq_ignore_ascii_case(b".ds_store") {
            return FileClass::System;
        }
        let Some(dot) = name.iter().rposition(|&b| b == b'.') else {
            return FileClass::Other;
        };
        if dot == 0 || dot + 1 == name.len() {
            return FileClass::Other;
        }
        let ext = &name[dot + 1..];
        if ext.len() > 12 {
            return FileClass::Other;
        }
        let mut lower = [0u8; 12];
        for (i, b) in ext.iter().enumerate() {
            lower[i] = b.to_ascii_lowercase();
        }
        Self::from_ext(&lower[..ext.len()])
    }

    fn from_ext(ext: &[u8]) -> FileClass {
        match ext {
            b"mkv" | b"mp4" | b"mov" | b"avi" | b"webm" | b"m4v" | b"wmv" | b"mts" | b"braw" | b"r3d" | b"prores" => {
                FileClass::Video
            }
            b"jpg" | b"jpeg" | b"png" | b"gif" | b"heic" | b"heif" | b"webp" | b"tif" | b"tiff" | b"raw" | b"cr2"
            | b"cr3" | b"nef" | b"arw" | b"dng" | b"psd" | b"svg" | b"bmp" | b"avif" => FileClass::Image,
            b"mp3" | b"flac" | b"wav" | b"aac" | b"m4a" | b"ogg" | b"aiff" | b"alac" | b"opus" => FileClass::Audio,
            b"zip" | b"tar" | b"gz" | b"tgz" | b"xz" | b"zst" | b"bz2" | b"7z" | b"rar" | b"dmg" | b"iso" | b"pkg"
            | b"img" | b"vmdk" | b"qcow2" | b"vdi" | b"deb" | b"rpm" | b"msi" | b"xip" => FileClass::Archive,
            b"rs" | b"go" | b"py" | b"js" | b"ts" | b"tsx" | b"jsx" | b"c" | b"h" | b"cc" | b"cpp" | b"hpp"
            | b"java" | b"kt" | b"swift" | b"rb" | b"php" | b"cs" | b"zig" | b"lua" | b"sh" | b"toml" | b"yaml"
            | b"yml" | b"json" | b"html" | b"css" | b"scss" | b"vue" | b"svelte" | b"md" | b"lock" | b"map" => {
                FileClass::Code
            }
            b"pdf" | b"doc" | b"docx" | b"xls" | b"xlsx" | b"ppt" | b"pptx" | b"key" | b"pages" | b"numbers"
            | b"txt" | b"rtf" | b"odt" | b"epub" | b"csv" => FileClass::Document,
            b"exe" | b"dll" | b"so" | b"dylib" | b"a" | b"o" | b"rlib" | b"app" | b"bin" | b"wasm" | b"jar"
            | b"framework" | b"node" => FileClass::Executable,
            b"db" | b"sqlite" | b"sqlite3" | b"parquet" | b"arrow" | b"npy" | b"safetensors" | b"gguf" | b"pt"
            | b"ckpt" | b"onnx" | b"h5" | b"bak" | b"realm" | b"ldb" => FileClass::Data,
            b"cache" | b"tmp" | b"temp" | b"log" | b"swp" | b"part" | b"crdownload" | b"rmeta" | b"d"
            | b"fingerprint" | b"pyc" => FileClass::Cache,
            b"plist" | b"kext" | b"dylib_cache" | b"sys" | b"ini" | b"conf" | b"ds_store" => FileClass::System,
            _ => FileClass::Other,
        }
    }
}

/// A file type by its name, as `--type` takes it: `video`, `images` and so
/// on, as [`FileClass::label`] gives them.
impl std::str::FromStr for FileClass {
    type Err = String;

    fn from_str(text: &str) -> Result<FileClass, String> {
        FileClass::FILES.into_iter().find(|c| c.label() == text).ok_or_else(|| {
            let all: Vec<&str> = FileClass::FILES.iter().map(|c| c.label()).collect();
            tss_strings::fill(
                tss_strings::STRINGS.values.not_one_of,
                &[("value", &format!("{text:?}")), ("choices", &all.join(", "))],
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_classify_case_insensitively() {
        // Arrange
        let names: [&[u8]; 4] = [b"holiday.MKV", b"x.tar.gz", b"main.rs", b"photo.HEIC"];

        // Act
        let got: Vec<FileClass> = names.iter().map(|n| FileClass::from_name(n)).collect();

        // Assert
        assert_eq!(
            got,
            [FileClass::Video, FileClass::Archive, FileClass::Code, FileClass::Image]
        );
    }

    #[test]
    fn names_without_a_usable_extension_are_other() {
        // Arrange
        let names: [&[u8]; 4] = [b"Makefile", b".bashrc", b"trailing.", b"\xff\xfe"];

        // Act
        let got: Vec<FileClass> = names.iter().map(|n| FileClass::from_name(n)).collect();

        // Assert
        assert!(got.iter().all(|c| *c == FileClass::Other), "{got:?}");
    }
}
