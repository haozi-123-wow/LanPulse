use std::path::{Path, PathBuf};

/// 清洗文件名：剥离路径、`..`、控制字符，按 UTF-8 截断到 120 字节。
pub fn safe_file_name(raw: &str) -> String {
    let mut name: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('\\', "/");
    name = name.rsplit('/').next().unwrap_or("").to_string();
    name = name.replace("..", "");
    name = name.trim_start_matches(['.', ' ']).trim().to_string();
    if name.is_empty() {
        return "file".into();
    }
    if name.len() <= 120 {
        return name;
    }
    let mut cut = 120;
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    name.truncate(cut);
    if name.is_empty() {
        "file".into()
    } else {
        name
    }
}

fn split_name(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(index) if index > 0 => (name[..index].to_string(), name[index..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

/// 同名文件自动编号：`report.pdf` → `report (1).pdf`。
pub fn unique_target(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, extension) = split_name(name);
    for index in 1..u32::MAX {
        let next = dir.join(format!("{stem} ({index}){extension}"));
        if !next.exists() {
            return next;
        }
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_path_traversal() {
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("a\\b\\c.txt"), "c.txt");
        assert_eq!(safe_file_name(".."), "file");
        assert_eq!(safe_file_name("报告\u{0}.pdf"), "报告.pdf");
    }

    #[test]
    fn truncates_by_utf8_boundary() {
        let name = "汉".repeat(100);
        let safe = safe_file_name(&name);
        assert!(safe.len() <= 120);
        assert!(std::str::from_utf8(safe.as_bytes()).is_ok());
    }
}
