//! `SKILL.md` parsing with progressive disclosure.
//!
//! 1. [`discover`] / [`read_meta`] read only the YAML frontmatter.
//! 2. [`load_instructions`] reads the Markdown body when a skill is activated.
//! 3. [`list_resources`] names bundled files without reading them.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{ExtensionError, Result};

pub const SKILL_FILE: &str = "SKILL.md";
const MAX_FRONTMATTER_BYTES: u64 = 64 * 1024;
const MAX_NAME_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
}

#[derive(Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
}

fn invalid(path: &Path, reason: impl Into<String>) -> ExtensionError {
    ExtensionError::InvalidSkill {
        path: path.to_owned(),
        reason: reason.into(),
    }
}

/// Consumes the frontmatter block, leaving the reader at the start of the body.
fn take_frontmatter(path: &Path, reader: &mut impl BufRead) -> Result<String> {
    let mut limited = reader.take(MAX_FRONTMATTER_BYTES);
    let mut line = String::new();
    limited
        .read_line(&mut line)
        .map_err(ExtensionError::io(path))?;
    if line.trim_start_matches('\u{feff}').trim_end() != "---" {
        return Err(invalid(path, "missing opening `---`"));
    }
    let mut yaml = String::new();
    loop {
        line.clear();
        let read = limited
            .read_line(&mut line)
            .map_err(ExtensionError::io(path))?;
        if read == 0 {
            return Err(invalid(path, "frontmatter is unterminated or too large"));
        }
        if line.trim_end() == "---" {
            return Ok(yaml);
        }
        yaml.push_str(&line);
    }
}

fn open(skill_dir: &Path) -> Result<(PathBuf, BufReader<File>)> {
    let path = skill_dir.join(SKILL_FILE);
    let file = File::open(&path).map_err(ExtensionError::io(&path))?;
    Ok((path, BufReader::new(file)))
}

pub fn read_meta(skill_dir: &Path) -> Result<SkillMeta> {
    let (path, mut reader) = open(skill_dir)?;
    let yaml = take_frontmatter(&path, &mut reader)?;
    let parsed: Frontmatter =
        serde_norway::from_str(&yaml).map_err(|err| invalid(&path, err.to_string()))?;

    let valid_name = !parsed.name.is_empty()
        && parsed.name.len() <= MAX_NAME_CHARS
        && parsed
            .name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid_name {
        return Err(invalid(
            &path,
            "name must be 1-64 lowercase letters, digits or hyphens",
        ));
    }
    let description = parsed.description.trim();
    if description.is_empty() || description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(invalid(&path, "description must be 1-1024 characters"));
    }
    Ok(SkillMeta {
        name: parsed.name,
        description: description.to_owned(),
        dir: skill_dir.to_owned(),
    })
}

/// Reads the Markdown instructions that follow the frontmatter.
pub fn load_instructions(skill: &SkillMeta) -> Result<String> {
    let (path, mut reader) = open(&skill.dir)?;
    take_frontmatter(&path, &mut reader)?;
    let mut body = String::new();
    reader
        .read_to_string(&mut body)
        .map_err(ExtensionError::io(&path))?;
    Ok(body)
}

/// Files bundled with the skill, relative to its directory. Symlinks inside the
/// skill are not followed.
pub fn list_resources(skill: &SkillMeta) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![skill.dir.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(ExtensionError::io(&dir))? {
            let entry = entry.map_err(ExtensionError::io(&dir))?;
            let kind = entry
                .file_type()
                .map_err(ExtensionError::io(entry.path()))?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file()
                && let Ok(relative) = entry.path().strip_prefix(&skill.dir)
                && relative != Path::new(SKILL_FILE)
            {
                found.push(relative.to_owned());
            }
        }
    }
    found.sort();
    Ok(found)
}

#[derive(Debug, Default)]
pub struct Discovery {
    pub skills: Vec<SkillMeta>,
    /// Skill directories that failed to parse, reported rather than hidden.
    pub errors: Vec<ExtensionError>,
}

/// Scans the immediate children of `root` for skills. A missing root is empty.
pub fn discover(root: &Path) -> Result<Discovery> {
    let mut discovery = Discovery::default();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(discovery),
        Err(err) => return Err(ExtensionError::io(root)(err)),
    };
    for entry in entries {
        let dir = entry.map_err(ExtensionError::io(root))?.path();
        if dir.join(SKILL_FILE).is_file() {
            match read_meta(&dir) {
                Ok(skill) => discovery.skills.push(skill),
                Err(err) => discovery.errors.push(err),
            }
        }
    }
    discovery.skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(discovery)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, dir: &str, contents: &str) -> PathBuf {
        let dir = root.join(dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SKILL_FILE), contents).unwrap();
        dir
    }

    #[test]
    fn discloses_metadata_then_instructions_then_resources() {
        let root = tempfile::tempdir().unwrap();
        let dir = write_skill(
            root.path(),
            "review",
            "---\nname: review\ndescription: >\n  Reviews code.\nlicense: MIT\n---\n# Steps\n---\nmore\n",
        );
        fs::create_dir(dir.join("scripts")).unwrap();
        fs::write(dir.join("scripts").join("run.sh"), "true").unwrap();

        let meta = read_meta(&dir).unwrap();
        assert_eq!(meta.name, "review");
        assert_eq!(meta.description, "Reviews code.");
        assert_eq!(load_instructions(&meta).unwrap(), "# Steps\n---\nmore\n");
        assert_eq!(
            list_resources(&meta).unwrap(),
            [Path::new("scripts").join("run.sh")]
        );
    }

    #[test]
    fn metadata_does_not_require_a_readable_body() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("binary-body");
        fs::create_dir(&dir).unwrap();
        let mut bytes = b"---\r\nname: binary-body\r\ndescription: d\r\n---\r\n".to_vec();
        bytes.extend([0xff, 0xfe]);
        fs::write(dir.join(SKILL_FILE), bytes).unwrap();

        let meta = read_meta(&dir).unwrap();
        assert!(load_instructions(&meta).is_err());
    }

    #[test]
    fn reports_invalid_skills_alongside_valid_ones() {
        let root = tempfile::tempdir().unwrap();
        write_skill(
            root.path(),
            "good",
            "---\nname: good\ndescription: d\n---\n",
        );
        write_skill(root.path(), "no-frontmatter", "# hi\n");
        write_skill(root.path(), "open", "---\nname: open\ndescription: d\n");
        write_skill(
            root.path(),
            "bad-name",
            "---\nname: ../x\ndescription: d\n---\n",
        );

        let found = discover(root.path()).unwrap();
        assert_eq!(found.skills.len(), 1);
        assert_eq!(found.errors.len(), 3);
    }

    #[test]
    fn missing_root_is_empty() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            discover(&root.path().join("none"))
                .unwrap()
                .skills
                .is_empty()
        );
    }
}
