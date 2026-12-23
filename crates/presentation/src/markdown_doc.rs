//! Workspace Markdown navigation and bounded, contained image reads. Rendering
//! is the frontend's job; these helpers never perform URL or ambient file I/O.
use crate::file_view::split_line;
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::Path,
};
use zevria_foundation::{
    contained_read::{OpenedRoot, RelativePath, read_regular},
    validate_selection_path,
};

pub const MAX_PREVIEW_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PREVIEW_IMAGES_PER_DOC: usize = 64;

pub fn is_markdown_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ["md", "markdown", "mkd", "mdown"]
            .iter()
            .any(|m| ext.eq_ignore_ascii_case(m))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownHeading {
    pub level: u8,
    pub text: String,
    pub slug: String,
    pub line: usize,
    pub source_range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockLineSpan {
    pub start_line: usize,
    pub end_line: usize,
    pub source_range: Range<usize>,
}

/// Prose lines, separated by `None` at code, display math and metadata blocks.
/// The lightweight index is deliberately separate from the rendering parser.
fn prose_lines(source: &str) -> impl Iterator<Item = Option<(usize, Range<usize>, &str)>> {
    let frontmatter_end = if source.lines().next() == Some("---") {
        source
            .lines()
            .skip(1)
            .position(|line| line.trim_end() == "---")
            .map(|i| i + 1)
    } else {
        None
    };
    let mut offset = 0;
    let mut fence = None::<(u8, usize)>;
    let mut display = None::<&str>;
    source
        .split_inclusive('\n')
        .enumerate()
        .map(move |(i, raw)| {
            let start = offset;
            offset += raw.len();
            if frontmatter_end.is_some_and(|end| i <= end) {
                return None;
            }
            let mut content = raw.trim_end_matches(['\r', '\n']);
            // A blockquote can contain headings and fenced blocks too.
            loop {
                let indent = content.bytes().take_while(|b| *b == b' ').count();
                if indent >= 4 || content[indent..].starts_with('\t') {
                    return None;
                }
                content = &content[indent..];
                let Some(quoted) = content.strip_prefix('>') else {
                    break;
                };
                content = quoted.strip_prefix(' ').unwrap_or(quoted);
            }
            let trimmed = content.trim_end();
            let marker = trimmed.as_bytes().first().copied();
            if let Some((f, len)) = fence {
                let count = trimmed.bytes().take_while(|&b| b == f).count();
                if count >= len && trimmed[count..].is_empty() {
                    fence = None;
                }
                return None;
            }
            if let Some(end) = display {
                if trimmed.ends_with(end) {
                    display = None;
                }
                return None;
            }
            if let Some(f @ (b'`' | b'~')) = marker {
                let len = trimmed.bytes().take_while(|&b| b == f).count();
                if len >= 3 && (f != b'`' || !trimmed[len..].contains('`')) {
                    fence = Some((f, len));
                    return None;
                }
            }
            for (open, close) in [("$$", "$$"), (r"\[", r"\]")] {
                if let Some(rest) = trimmed.strip_prefix(open) {
                    if !rest.ends_with(close) {
                        display = Some(close);
                    }
                    return None;
                }
            }
            Some((i + 1, start..offset, content))
        })
}

pub fn extract_headings(source: &str) -> Vec<MarkdownHeading> {
    let mut headings = Vec::new();
    let mut slugs = HashSet::new();
    let mut suffixes = HashMap::<String, usize>::new();
    let mut paragraph: Option<(usize, usize, String)> = None;
    let mut push = |level, label: &str, line, source_range| {
        let text = heading_text(label);
        let base: String = text
            .chars()
            .flat_map(char::to_lowercase)
            .filter_map(|c| match c {
                ' ' | '\t' => Some('-'),
                '-' | '_' => Some(c),
                _ if c.is_alphanumeric() || matches!(c, '\u{0300}'..='\u{036f}') => Some(c),
                _ => None,
            })
            .collect();
        let mut slug = base.clone();
        if !slugs.insert(slug.clone()) {
            let suffix = suffixes.entry(base.clone()).or_insert(0);
            loop {
                *suffix += 1;
                slug = format!("{base}-{suffix}");
                if slugs.insert(slug.clone()) {
                    break;
                }
            }
        }
        headings.push(MarkdownHeading {
            level,
            text,
            slug,
            line,
            source_range,
        });
    };
    for line in prose_lines(source) {
        let Some((line, range, content)) = line else {
            paragraph = None;
            continue;
        };
        let content = content.trim_end();
        let hashes = content.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes)
            && (hashes == content.len() || content[hashes..].starts_with([' ', '\t']))
        {
            let label = &content[hashes..];
            let without_suffix = label.trim_end_matches('#');
            let label = if without_suffix.ends_with([' ', '\t']) {
                without_suffix
            } else {
                label
            };
            push(hashes as u8, label.trim(), line, range);
            paragraph = None;
        } else if !content.is_empty()
            && (content.bytes().all(|b| b == b'=') || content.bytes().all(|b| b == b'-'))
        {
            if let Some((line, start, label)) = paragraph.take() {
                push(
                    if content.starts_with('=') { 1 } else { 2 },
                    &label,
                    line,
                    start..range.end,
                );
            }
        } else if content.is_empty()
            || reference_definition(content).is_some()
            || content.starts_with(['<', '>'])
            || thematic_break(content)
            || list_marker(content)
        {
            paragraph = None;
        } else if let Some((_, _, label)) = &mut paragraph {
            label.push(' ');
            label.push_str(content);
        } else {
            paragraph = Some((line, range.start, content.into()));
        }
    }
    headings
}

fn thematic_break(s: &str) -> bool {
    let Some(marker @ (b'-' | b'*' | b'_')) = s.as_bytes().first().copied() else {
        return false;
    };
    s.bytes().filter(|b| !b.is_ascii_whitespace()).count() >= 3
        && s.bytes().all(|b| b == marker || b.is_ascii_whitespace())
}

fn list_marker(s: &str) -> bool {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    ["- ", "+ ", "* "]
        .iter()
        .any(|marker| s.starts_with(marker))
        || ((1..=9).contains(&n) && (s[n..].starts_with(". ") || s[n..].starts_with(") ")))
}

/// Lightweight inline label extraction (links keep their labels, not targets).
fn heading_text(mut input: &str) -> String {
    let mut out = String::new();
    while !input.is_empty() {
        if let Some((code, tail)) = code_span(input) {
            out.push_str(code.trim());
            input = tail;
            continue;
        }
        if let Some((label, tail)) = bracketed(input.strip_prefix('!').unwrap_or(input)) {
            let rest = tail
                .strip_prefix('(')
                .and_then(inline_destination)
                .map(|(_, rest)| rest)
                .or_else(|| bracketed(tail).map(|(_, rest)| rest));
            if let Some(rest) = rest {
                // The label may itself contain emphasis, but not another link.
                for c in label
                    .chars()
                    .filter(|&c| !matches!(c, '*' | '`' | '~' | '_'))
                {
                    out.push(c);
                }
                input = rest;
                continue;
            }
        }
        let c = input.chars().next().unwrap();
        input = &input[c.len_utf8()..];
        match c {
            '\\' if input.starts_with(|c: char| c.is_ascii_punctuation()) => {
                out.push(input.as_bytes()[0] as char);
                input = &input[1..];
            }
            '_' if out.ends_with(char::is_alphanumeric)
                && input.starts_with(char::is_alphanumeric) =>
            {
                out.push(c)
            }
            '*' | '_' | '`' | '~' => {}
            '&' => {
                if let Some((decoded, tail)) = entity(input) {
                    out.push(decoded);
                    input = tail;
                } else {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out.trim().to_owned()
}

fn entity(input: &str) -> Option<(char, &str)> {
    let end = input.bytes().take(12).position(|b| b == b';')?;
    let name = &input[..end];
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let code = name.strip_prefix('#')?;
            let value = if let Some(hex) = code.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                code.parse().ok()?
            };
            char::from_u32(value)?
        }
    };
    Some((c, &input[end + 1..]))
}

pub fn find_heading_by_anchor<'a>(
    headings: &'a [MarkdownHeading],
    fragment: &str,
) -> Option<&'a MarkdownHeading> {
    let fragment = fragment.strip_prefix('#').unwrap_or(fragment);
    headings.iter().find(|h| h.slug == fragment).or_else(|| {
        let decoded = percent_decode(fragment)?;
        headings.iter().find(|h| h.slug == decoded)
    })
}

/// One-based, inclusive source coordinates, independent of editor selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceLines {
    pub start: usize,
    pub end: usize,
}

impl SourceLines {
    pub fn single(line: usize) -> Self {
        Self {
            start: line,
            end: line,
        }
    }

    fn parse(fragment: &str) -> Option<Self> {
        let digits = fragment.strip_prefix('L')?;
        let (start, end) = digits.split_once("-L").unwrap_or((digits, digits));
        if ![start, end]
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let (start, end) = (start.parse().ok()?, end.parse().ok()?);
        (start > 0 && start <= end).then_some(Self { start, end })
    }
}

impl std::fmt::Display for SourceLines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "L{}", self.start)?;
        if self.start != self.end {
            write!(f, "-L{}", self.end)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownLinkTarget {
    Anchor(String),
    WorkspaceFile {
        path: String,
        lines: Option<SourceLines>,
        anchor: Option<String>,
    },
    External(String),
    Blocked,
}

impl MarkdownLinkTarget {
    pub fn tooltip(self) -> String {
        match self {
            Self::Blocked => "Link blocked".into(),
            Self::Anchor(anchor) => format!("#{anchor}"),
            Self::External(url) => url,
            Self::WorkspaceFile {
                mut path,
                lines,
                anchor,
            } => {
                if let Some(lines) = lines {
                    path.push_str(&format!("#{lines}"));
                }
                if let Some(anchor) = anchor {
                    path.push('#');
                    path.push_str(&anchor);
                }
                path
            }
        }
    }
}

pub fn resolve_chat_link(href: &str) -> MarkdownLinkTarget {
    resolve_link(None, href).unwrap_or(MarkdownLinkTarget::Blocked)
}

pub fn resolve_markdown_link(current_doc_path: &str, href: &str) -> MarkdownLinkTarget {
    resolve_link(Some(current_doc_path), href).unwrap_or(MarkdownLinkTarget::Blocked)
}

fn resolve_link(current: Option<&str>, href: &str) -> Option<MarkdownLinkTarget> {
    use MarkdownLinkTarget::*;
    if href.chars().any(char::is_control) {
        return None;
    }
    let href = href.trim();
    if has_scheme(href, "http") || has_scheme(href, "https") {
        let (_, rest) = href.split_once(':')?;
        let authority = rest.strip_prefix("//")?.split(['/', '?', '#']).next()?;
        if authority.is_empty() || authority.contains('\\') {
            return None;
        }
        return zevria_content::citations::safe_http_url(href).map(External);
    }
    if has_scheme(href, "mailto") {
        let (_, address) = href.split_once(':')?;
        let decoded = percent_decode(address)?;
        return (!decoded.is_empty()
            && !address.starts_with("//")
            && !decoded.contains('\\')
            && !address.contains(char::is_whitespace))
        .then(|| External(href.to_owned()));
    }
    if ["javascript", "vbscript", "data", "file"]
        .iter()
        .any(|s| has_scheme(href, s))
        || matches!(href.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
    {
        return None;
    }
    let (path, anchor) = match href.split_once('#') {
        Some((path, fragment)) => (path, Some(percent_decode(fragment)?)),
        None => (href, None),
    };
    let (name, line) = split_line(path.split('?').next()?).ok()?;
    // A numeric suffix is ambiguous with an unknown URI scheme. Only
    // accept filename-like prefixes, never a bare host:port or scheme:123.
    if line.is_some() && !name.contains(['/', '.']) {
        return None;
    }
    let (lines, anchor) = match anchor {
        Some(a)
            if a.strip_prefix('L').is_some_and(|s| {
                s.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+')
            }) =>
        {
            if line.is_some() {
                return None;
            }
            (Some(SourceLines::parse(&a)?), None)
        }
        other => (line.map(SourceLines::single), other),
    };
    if path.is_empty() {
        if let Some(anchor) = anchor {
            return Some(Anchor(anchor));
        }
        let doc = current?;
        validate_selection_path(doc).ok()?;
        return Some(WorkspaceFile {
            path: doc.into(),
            lines,
            anchor: None,
        });
    }
    let path = normalize_relative(current, &percent_decode(name)?)?;
    Some(WorkspaceFile {
        path,
        lines,
        anchor,
    })
}

fn has_scheme(url: &str, scheme: &str) -> bool {
    url.split_once(':')
        .is_some_and(|(s, _)| s.eq_ignore_ascii_case(scheme))
}

fn percent_decode(input: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(input.len());
    let mut input = input.bytes();
    while let Some(b) = input.next() {
        bytes.push(if b == b'%' {
            let hi = (input.next()? as char).to_digit(16)?;
            let lo = (input.next()? as char).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    let text = String::from_utf8(bytes).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

fn normalize_relative(current: Option<&str>, target: &str) -> Option<String> {
    // URL paths are portable: neither encoded separators nor backslashes may
    // turn a relative link into a rooted path, drive, or NTFS stream.
    if target.is_empty() || target.starts_with('/') || target.contains(['\\', ':']) {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(current) = current {
        validate_selection_path(current).ok()?;
        parts.extend(current.split('/'));
        parts.pop();
    }
    for part in target.split('/') {
        match part {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            "" => return None,
            normal => parts.push(normal),
        }
    }
    let path = parts.join("/");
    validate_selection_path(&path).ok()?;
    Some(path)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownImageRef {
    DataUri,
    WorkspaceRelative(String),
    BlockedRemote,
    Unsupported,
}

pub fn classify_image_url(current_doc_path: &str, raw_url: &str) -> MarkdownImageRef {
    use MarkdownImageRef::*;
    if raw_url.chars().any(char::is_control) {
        return Unsupported;
    }
    let url = raw_url.trim();
    if has_scheme(url, "data") {
        return DataUri;
    }
    if has_scheme(url, "http") || has_scheme(url, "https") || url.starts_with("//") {
        return BlockedRemote;
    }
    url.split(['?', '#'])
        .next()
        .and_then(percent_decode)
        .and_then(|p| normalize_relative(Some(current_doc_path), &p))
        .map(WorkspaceRelative)
        .unwrap_or(Unsupported)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalImageKind {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
    Tiff,
    Svg,
}

impl LocalImageKind {
    fn from_path(path: &Path) -> Option<Self> {
        Some(
            match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
                "png" => Self::Png,
                "jpg" | "jpeg" => Self::Jpeg,
                "gif" => Self::Gif,
                "webp" => Self::Webp,
                "bmp" => Self::Bmp,
                "tif" | "tiff" => Self::Tiff,
                "svg" => Self::Svg,
                _ => return None,
            },
        )
    }
}

pub struct LoadedLocalImage {
    pub relative_path: String,
    pub kind: LocalImageKind,
    pub bytes: Vec<u8>,
}

pub fn load_workspace_image(root: &Path, relative_path: &str) -> Result<LoadedLocalImage> {
    validate_selection_path(relative_path)?;
    let name = Path::new(relative_path);
    // Validate even the pre-canonical spelling (in particular Windows device names).
    RelativePath::new(name)?;
    let kind = LocalImageKind::from_path(name).context("Unsupported image format")?;
    ensure!(root.is_absolute(), "Workspace location is unavailable");
    let root = root.canonicalize().context("Cannot open the workspace")?;
    let handle = OpenedRoot::open_absolute(&root)?;
    let canonical = root
        .join(name)
        .canonicalize()
        .context("Image missing or unreadable")?;
    let target = canonical
        .strip_prefix(&root)
        .context("Image is outside this workspace")?;
    ensure!(
        LocalImageKind::from_path(target) == Some(kind),
        "Image target has a different format"
    );
    let file = handle.open_file(&RelativePath::new(target)?)?;
    Ok(LoadedLocalImage {
        relative_path: relative_path.to_owned(),
        kind,
        bytes: read_regular(file, MAX_PREVIEW_IMAGE_BYTES)?,
    })
}

/// A prefetch hint, not an authorization check. Reference definitions may
/// follow their uses; only images actually referenced by the document count.
pub fn extract_image_urls(source: &str) -> Vec<String> {
    enum Image<'a> {
        Inline(&'a str),
        Reference(String),
    }
    let mut definitions = HashMap::new();
    let mut images = Vec::new();
    for (_, _, line) in prose_lines(source).flatten() {
        if let Some((key, dest)) = reference_definition(line) {
            definitions.entry(key).or_insert(dest);
            continue;
        }
        let mut input = line;
        while let Some(i) = input.find(['!', '<', '`', '\\']) {
            input = &input[i..];
            if let Some((_, rest)) = code_span(input) {
                input = rest;
                continue;
            }
            if let Some(rest) = input.strip_prefix('\\')
                && rest.starts_with(|c: char| c.is_ascii_punctuation())
            {
                input = &rest[1..];
                continue;
            }
            if let Some((label, rest)) = input.strip_prefix('!').and_then(bracketed) {
                if let Some((dest, tail)) = rest.strip_prefix('(').and_then(inline_destination) {
                    images.push(Image::Inline(dest));
                    input = tail;
                } else {
                    let (name, tail) = bracketed(rest).unwrap_or((label, rest));
                    images.push(Image::Reference(ref_key(if name.is_empty() {
                        label
                    } else {
                        name
                    })));
                    input = tail;
                }
                continue;
            }
            if let Some((dest, rest)) = html_image(input) {
                images.push(Image::Inline(dest));
                input = rest;
                continue;
            }
            let skip = if input.starts_with('`') {
                input.bytes().take_while(|&b| b == b'`').count()
            } else {
                1
            };
            input = &input[skip..];
        }
    }
    let mut seen = HashSet::new();
    images
        .into_iter()
        .filter_map(|image| match image {
            Image::Inline(url) => Some(url),
            Image::Reference(key) => definitions.get(&key).copied(),
        })
        .filter(|&url| !url.is_empty() && seen.insert(url))
        .take(MAX_PREVIEW_IMAGES_PER_DOC)
        .map(unescape_destination)
        .collect()
}

fn unescape_destination(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '&'
            && let Some((decoded, tail)) = entity(rest)
        {
            out.push(decoded);
            rest = tail;
        } else if c == '\\' && rest.starts_with(|c: char| c.is_ascii_punctuation()) {
            out.push(rest.as_bytes()[0] as char);
            rest = &rest[1..];
        } else {
            out.push(c);
        }
    }
    out
}

fn code_span(input: &str) -> Option<(&str, &str)> {
    let n = input.bytes().take_while(|&b| b == b'`').count();
    if n == 0 {
        return None;
    }
    let mut index = n;
    while let Some(i) = input[index..].find('`') {
        index += i;
        let len = input[index..].bytes().take_while(|&b| b == b'`').count();
        if len == n {
            return Some((&input[n..index], &input[index + n..]));
        }
        index += len;
    }
    None
}

fn bracketed(input: &str) -> Option<(&str, &str)> {
    let input = input.strip_prefix('[')?;
    let (mut depth, mut escaped) = (1, false);
    for (i, c) in input.char_indices() {
        // Labels have a CommonMark limit; bound work on malformed input too.
        if i > 4096 {
            break;
        }
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&input[..i], &input[i + 1..]));
                }
            }
            '\\' => escaped = true,
            _ => {}
        }
    }
    None
}

fn ref_key(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn reference_definition(line: &str) -> Option<(String, &str)> {
    let (label, tail) = bracketed(line)?;
    let (dest, _) = destination(tail.strip_prefix(':')?.trim_start())?;
    (!label.is_empty() && !dest.is_empty()).then(|| (ref_key(label), dest))
}

fn inline_destination(input: &str) -> Option<(&str, &str)> {
    let (dest, tail) = destination(input.trim_start())?;
    let tail = tail.trim_start();
    if let Some(end) = tail.strip_prefix(')') {
        return Some((dest, end));
    }
    let delimiter = tail.chars().next()?;
    let close = match delimiter {
        '\'' | '"' => delimiter,
        '(' => ')',
        _ => return None,
    };
    let mut escaped = false;
    for (i, c) in tail[1..].char_indices() {
        if escaped {
            escaped = false;
        } else if c == close {
            return Some((dest, tail[i + 2..].trim_start().strip_prefix(')')?));
        } else if c == '\\' {
            escaped = true;
        }
    }
    None
}

fn destination(input: &str) -> Option<(&str, &str)> {
    let (mut depth, mut escaped) = (0, false);
    let angle = input.starts_with('<');
    let start = usize::from(angle);
    for (i, c) in input.char_indices().skip(start) {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '>' if angle => return Some((&input[1..i], &input[i + 1..])),
            '(' if !angle => {
                depth += 1;
                if depth > 32 {
                    return None;
                }
            }
            ')' if !angle && depth > 0 => depth -= 1,
            ')' if !angle => return Some((&input[..i], &input[i..])),
            c if !angle && c.is_whitespace() => {
                return (depth == 0).then_some((&input[..i], &input[i..]));
            }
            _ => {}
        }
    }
    (!angle && depth == 0).then_some((input, ""))
}

fn html_image(input: &str) -> Option<(&str, &str)> {
    if !input.get(..4)?.eq_ignore_ascii_case("<img") || !input[4..].starts_with(char::is_whitespace)
    {
        return None;
    }
    let mut attributes = input[4..].trim_start();
    let mut source = None;
    loop {
        if let Some(rest) = attributes
            .strip_prefix('>')
            .or_else(|| attributes.strip_prefix("/>"))
        {
            return Some((source?, rest));
        }
        let end =
            attributes.find(|c: char| c.is_whitespace() || matches!(c, '=' | '<' | '>' | '/'))?;
        if end == 0 {
            return None;
        }
        let name = &attributes[..end];
        attributes = attributes[end..].trim_start();
        let Some(value) = attributes.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let (value, tail) = if value.starts_with(['\'', '"']) {
            let end = value[1..].find(value.as_bytes()[0] as char)? + 1;
            (&value[1..end], &value[end + 1..])
        } else {
            let end = value.find(|c: char| c.is_whitespace() || c == '>')?;
            value.split_at(end)
        };
        if name.eq_ignore_ascii_case("src") && source.is_none() {
            source = Some(value);
        }
        attributes = tail.trim_start();
    }
}

#[cfg(test)]
mod tests;
