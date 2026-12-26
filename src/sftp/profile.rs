use super::TransferMode;

#[derive(Default)]
pub(super) struct Profile {
    pub(super) files: usize,
    pub(super) total: u128,
    compressed: u128,
    text: u128,
    large: bool,
}

impl Profile {
    pub(super) fn add(&mut self, path: &std::path::Path, size: u64) {
        self.files += 1;
        self.large |= size >= 256 * 1024 * 1024;
        let weight = u128::from(size);
        self.total += weight;
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        match ext.to_ascii_lowercase().as_str() {
            "jar" | "war" | "ear" | "zip" | "rar" | "7z" | "gz" | "tgz" | "xz" | "bz2" | "zst"
            | "br" | "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif" | "mp4" | "mkv" | "mov"
            | "mp3" | "aac" | "flac" | "apk" | "deb" | "rpm" | "docx" | "xlsx" | "pptx"
            | "woff" | "woff2" => {
                self.compressed += weight;
            }
            "html" | "htm" | "css" | "js" | "mjs" | "jsx" | "ts" | "tsx" | "json" | "map"
            | "svg" | "vue" | "xml" | "txt" | "md" | "yaml" | "yml" | "toml" | "sql" | "csv"
            | "log" | "py" | "rs" | "go" | "java" | "php" | "sh" | "conf" | "ini" | "scss"
            | "less" => self.text += weight,
            _ => {}
        }
    }
    pub(super) fn mode(&self) -> TransferMode {
        if self.large || self.total == 0 {
            TransferMode::Direct
        } else if self.compressed * 100 >= self.total * 80 {
            if self.files >= 20 {
                TransferMode::Tar
            } else {
                TransferMode::Direct
            }
        } else if self.files >= 20 || self.text * 100 >= self.total * 60 {
            TransferMode::Gzip
        } else {
            TransferMode::Direct
        }
    }
}
