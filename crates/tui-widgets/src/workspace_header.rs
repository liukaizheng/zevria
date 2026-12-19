//! Persistent workspace metadata shown above every session pane.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

use crate::{
    text::{display_width, truncate_display_width, truncate_leading_display_width},
    theme::theme,
};

const WORKSPACE_PREFIX: &str = "zevria  ";
const WORKSPACE_PREFIX_WIDTH: u16 = 8;
const GIT_PREFIX: &str = "git:";
const HEADER_GAP_WIDTH: usize = 2;
const MIN_GIT_STATUS_WIDTH: usize = 2;
const DETACHED_ID_WIDTH: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
enum GitState {
    Branch(String),
    Detached(String),
    None,
}

impl GitState {
    fn label(&self) -> Option<String> {
        match self {
            Self::Branch(branch) => Some(format!("{GIT_PREFIX}{branch}")),
            Self::Detached(id) => Some(format!("{GIT_PREFIX}detached@{id}")),
            Self::None => None,
        }
    }
}

#[derive(Debug)]
pub struct WorkspaceHeader {
    startup_workspace: PathBuf,
    workspace_display: String,
    git: GitState,
}

impl WorkspaceHeader {
    pub fn new(startup_workspace: PathBuf) -> Self {
        let startup_workspace = absolute_workspace(startup_workspace);
        let home = zevria_foundation::runtime_paths::home_dir().ok();
        let workspace_display = abbreviate_home(&startup_workspace, home.as_deref());
        let mut header = Self {
            startup_workspace,
            workspace_display,
            git: GitState::None,
        };
        header.refresh();
        header
    }

    /// Re-discover the repository and re-read HEAD outside the render path.
    pub fn refresh(&mut self) {
        self.git = discover_git_dir(&self.startup_workspace)
            .map_or(GitState::None, |git_dir| read_head(&git_dir));
    }

    /// A single left-aligned workspace line; no dependency on a patched font.
    pub fn render(&self, buffer: &mut Buffer, area: Rect, accent: Color) {
        let area = area.intersection(buffer.area);
        if area.is_empty() {
            return;
        }
        let row = Rect { height: 1, ..area };
        let colors = theme();
        buffer.set_style(
            row,
            Style::new()
                .fg(colors.text.primary)
                .bg(colors.surfaces.canvas),
        );
        for x in row.x..row.right() {
            buffer[(x, row.y)].set_symbol(" ");
        }
        let mut x = row.x;
        if row.width > WORKSPACE_PREFIX_WIDTH {
            buffer.set_stringn(
                x,
                row.y,
                WORKSPACE_PREFIX.trim_end(),
                6,
                Style::new().fg(accent).add_modifier(Modifier::BOLD),
            );
            x += WORKSPACE_PREFIX_WIDTH;
        }
        let (workspace, git) = self.fitted_segments(usize::from(row.right() - x));
        let (end, _) = buffer.set_stringn(
            x,
            row.y,
            &workspace,
            display_width(&workspace),
            Style::new().fg(colors.text.primary),
        );
        if let Some(git) = git {
            buffer.set_stringn(
                end + HEADER_GAP_WIDTH as u16,
                row.y,
                &git,
                display_width(&git),
                Style::new().fg(colors.text.muted),
            );
        }
        // Wide graphemes reset the continuation cells in Ratatui.
        buffer.set_style(row, Style::new().bg(colors.surfaces.canvas));
    }

    fn fitted_segments(&self, max_width: usize) -> (String, Option<String>) {
        if max_width == 0 {
            return (String::new(), None);
        }

        let Some(git_label) = self.git.label() else {
            return (
                truncate_leading_display_width(&self.workspace_display, max_width),
                None,
            );
        };
        let min_git_label_width = display_width(GIT_PREFIX) + MIN_GIT_STATUS_WIDTH;
        if max_width
            < 1_usize
                .saturating_add(HEADER_GAP_WIDTH)
                .saturating_add(min_git_label_width)
        {
            return (
                truncate_leading_display_width(&self.workspace_display, max_width),
                None,
            );
        }

        let available = max_width.saturating_sub(HEADER_GAP_WIDTH);
        let workspace_width = display_width(&self.workspace_display);
        let git_width = display_width(&git_label);
        let (workspace_budget, git_budget) =
            if workspace_width.saturating_add(git_width) <= available {
                (workspace_width, git_width)
            } else {
                let balanced_git = available
                    .saturating_sub(available / 2)
                    .max(min_git_label_width)
                    .min(available.saturating_sub(1));
                let balanced_workspace = available.saturating_sub(balanced_git);
                if workspace_width <= balanced_workspace {
                    (workspace_width, available.saturating_sub(workspace_width))
                } else if git_width <= balanced_git {
                    (available.saturating_sub(git_width), git_width)
                } else {
                    (balanced_workspace, balanced_git)
                }
            };

        (
            truncate_leading_display_width(&self.workspace_display, workspace_budget),
            Some(truncate_display_width(&git_label, git_budget)),
        )
    }
}

fn absolute_workspace(workspace: PathBuf) -> PathBuf {
    if workspace.is_absolute() {
        return workspace;
    }
    std::env::current_dir().map_or(workspace.clone(), |current| current.join(workspace))
}

fn abbreviate_home(path: &Path, home: Option<&Path>) -> String {
    let display = zevria_presentation::paths::display_path(path, home);
    // Normalize only presentation, after component-aware home matching. A
    // backslash is a filename character on Unix, not a path separator.
    if cfg!(windows) {
        display.replace('\\', "/")
    } else {
        display
    }
}

fn discover_git_dir(workspace: &Path) -> Option<PathBuf> {
    for ancestor in workspace.ancestors() {
        let marker = ancestor.join(".git");
        match fs::metadata(&marker) {
            Ok(metadata) if metadata.is_dir() => return Some(marker),
            Ok(metadata) if metadata.is_file() => return parse_gitdir_marker(&marker),
            Ok(_) => return None,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

fn parse_gitdir_marker(marker: &Path) -> Option<PathBuf> {
    let content = fs::read_to_string(marker).ok()?;
    let mut lines = content.lines();
    let target = lines.next()?.trim().strip_prefix("gitdir:")?.trim();
    if target.is_empty() || lines.any(|line| !line.trim().is_empty()) {
        return None;
    }
    let target = PathBuf::from(target);
    Some(if target.is_absolute() {
        target
    } else {
        marker.parent()?.join(target)
    })
}

fn read_head(git_dir: &Path) -> GitState {
    let Ok(content) = fs::read_to_string(git_dir.join("HEAD")) else {
        return GitState::None;
    };
    let mut lines = content.lines();
    let Some(head) = lines.next().map(str::trim) else {
        return GitState::None;
    };
    if head.is_empty() || lines.any(|line| !line.trim().is_empty()) {
        return GitState::None;
    }

    if let Some(reference) = head.strip_prefix("ref:").map(str::trim) {
        let Some(branch) = reference.strip_prefix("refs/heads/") else {
            return GitState::None;
        };
        if branch.is_empty() || branch.chars().any(char::is_whitespace) {
            return GitState::None;
        }
        return GitState::Branch(branch.to_string());
    }

    if matches!(head.len(), 40 | 64) && head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return GitState::Detached(head.chars().take(DETACHED_ID_WIDTH).collect());
    }

    GitState::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use unicode_segmentation::UnicodeSegmentation as _;

    const ACCENT: Color = Color::Green;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture directory");
        }
        fs::write(path, content).expect("write fixture");
    }

    fn rendering_header(path: &str, git: GitState) -> WorkspaceHeader {
        WorkspaceHeader {
            startup_workspace: PathBuf::from(path),
            workspace_display: path.to_string(),
            git,
        }
    }

    fn render(header: &WorkspaceHeader, width: u16, height: u16, area: Rect) -> Buffer {
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
        header.render(&mut buffer, area, ACCENT);
        buffer
    }

    fn row_text(buffer: &Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    }

    fn assert_wordmark_style(buffer: &Buffer, x: u16, y: u16) {
        for offset in 0..6 {
            assert_eq!(buffer[(x + offset, y)].fg, ACCENT);
            assert_eq!(buffer[(x + offset, y)].modifier, Modifier::BOLD);
        }
    }

    #[test]
    fn workspace_mark_and_git_prefix_fit_their_cell_budgets() {
        assert_eq!(
            display_width(WORKSPACE_PREFIX),
            usize::from(WORKSPACE_PREFIX_WIDTH)
        );
        assert_eq!(display_width(GIT_PREFIX), 4);
    }

    fn assert_formatted_path(path: &Path, home: Option<&Path>, expected: &str) {
        assert!(path.is_absolute(), "native absolute fixture: {path:?}");
        let workspace_display = abbreviate_home(path, home);
        assert_eq!(workspace_display, expected);
        let header = WorkspaceHeader {
            startup_workspace: path.to_path_buf(),
            workspace_display,
            git: GitState::None,
        };
        let width = u16::try_from(display_width(WORKSPACE_PREFIX) + display_width(expected))
            .expect("header width");
        let buffer = render(&header, width, 1, Rect::new(0, 0, width, 1));
        assert!(row_text(&buffer, 0).starts_with(WORKSPACE_PREFIX));
        assert_wordmark_style(&buffer, 0, 0);
        let mut x = display_width(WORKSPACE_PREFIX);
        for grapheme in expected.graphemes(true) {
            let cell = &buffer[(u16::try_from(x).expect("cell offset"), 0)];
            assert_eq!(cell.symbol(), grapheme);
            assert_eq!(cell.fg, theme().text.primary);
            assert_eq!(cell.modifier, Modifier::empty());
            let next = x + display_width(grapheme);
            for continuation in x + 1..next {
                assert_eq!(
                    buffer[(u16::try_from(continuation).unwrap(), 0)].symbol(),
                    " "
                );
            }
            x = next;
        }
        assert_eq!(x, usize::from(width));
        assert!((0..width).all(|x| buffer[(x, 0)].bg == theme().surfaces.canvas));
    }

    #[test]
    fn home_prefix_is_abbreviated() {
        let (root, root_display) = if cfg!(windows) {
            (Path::new(r"C:\"), "C:/")
        } else {
            (Path::new("/"), "/")
        };
        let home = root.join("home/alex");
        assert!(home.is_absolute());
        for (path, expected) in [
            (
                "home/alex/Documents/codes/zevria",
                "~/Documents/codes/zevria",
            ),
            ("home/alex/用户/🧑🏽‍💻", "~/用户/🧑🏽‍💻"),
            ("home/alex", "~"),
            ("home/alex/", "~"),
        ] {
            assert_formatted_path(&root.join(path), Some(&home), expected);
        }
        for path in ["home/alexandra/workspace", "workspace/project"] {
            assert_formatted_path(
                &root.join(path),
                Some(&home),
                &format!("{root_display}{path}"),
            );
        }
        for home in [None, Some(Path::new("")), Some(Path::new("home/alex"))] {
            assert_formatted_path(
                &root.join("home/alex/workspace"),
                home,
                &format!("{root_display}home/alex/workspace"),
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn drive_and_unc_paths_use_slashes_before_fitting_and_styling() {
        for (path, home, expected) in [
            (r"C:\work\zevria", None, "C:/work/zevria"),
            (r"C:\work/zevria", None, "C:/work/zevria"),
            (
                r"C:\Users\alex\work\zevria",
                Some(r"C:\Users\alex"),
                "~/work/zevria",
            ),
            (r"D:\work\zevria", Some(r"C:\work"), "D:/work/zevria"),
            (
                r"\\server\share\work\zevria",
                None,
                "//server/share/work/zevria",
            ),
            (
                r"\\server\share\home\alex\work\zevria",
                Some(r"\\server\share\home\alex"),
                "~/work/zevria",
            ),
        ] {
            assert_formatted_path(Path::new(path), home.map(Path::new), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn literal_backslashes_remain_filename_characters_in_display_and_styling() {
        let home = Path::new("/home/alex");
        let path = Path::new(r"/home/alex/work\space/zev\ria");
        assert_formatted_path(path, Some(home), r"~/work\space/zev\ria");
        assert_formatted_path(path, None, r"/home/alex/work\space/zev\ria");
        assert_formatted_path(
            Path::new(r"/home/alex\work/zevria"),
            Some(home),
            r"/home/alex\work/zevria",
        );
    }

    #[test]
    fn reads_symbolic_branch_from_normal_git_directory() {
        let workspace = tempdir().expect("workspace");
        write(
            &workspace.path().join(".git/HEAD"),
            "ref: refs/heads/main\n",
        );

        let header = WorkspaceHeader::new(workspace.path().to_path_buf());
        assert_eq!(header.startup_workspace, workspace.path());
        assert_eq!(header.git, GitState::Branch("main".to_string()));
        assert_eq!(header.git.label().as_deref(), Some("git:main"));
    }

    #[test]
    fn discovers_repository_above_nested_workspace() {
        let repository = tempdir().expect("repository");
        write(
            &repository.path().join(".git/HEAD"),
            "ref: refs/heads/feature/nested\n",
        );
        let workspace = repository.path().join("one/two/workspace");
        fs::create_dir_all(&workspace).expect("nested workspace");

        let header = WorkspaceHeader::new(workspace);
        assert_eq!(header.git, GitState::Branch("feature/nested".to_string()));
    }

    #[test]
    fn resolves_relative_gitdir_marker() {
        let fixture = tempdir().expect("fixture");
        let workspace = fixture.path().join("worktree");
        let git_dir = fixture.path().join("metadata/worktrees/topic");
        fs::create_dir_all(&workspace).expect("worktree");
        write(
            &workspace.join(".git"),
            "gitdir: ../metadata/worktrees/topic\n",
        );
        write(&git_dir.join("HEAD"), "ref: refs/heads/worktree-topic\n");

        let header = WorkspaceHeader::new(workspace);
        assert_eq!(header.git, GitState::Branch("worktree-topic".to_string()));
    }

    #[test]
    fn shortens_detached_head() {
        let workspace = tempdir().expect("workspace");
        write(
            &workspace.path().join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        );

        let header = WorkspaceHeader::new(workspace.path().to_path_buf());
        assert_eq!(header.git, GitState::Detached("01234567".to_string()));
        assert_eq!(header.git.label().as_deref(), Some("git:detached@01234567"));
    }

    #[test]
    fn missing_and_malformed_metadata_fail_silently() {
        let missing = tempdir().expect("missing repository");
        assert_eq!(
            WorkspaceHeader::new(missing.path().to_path_buf()).git,
            GitState::None
        );

        let malformed_head = tempdir().expect("malformed HEAD");
        write(
            &malformed_head.path().join(".git/HEAD"),
            "ref: refs/heads/\n",
        );
        assert_eq!(
            WorkspaceHeader::new(malformed_head.path().to_path_buf()).git,
            GitState::None
        );

        let malformed_marker = tempdir().expect("malformed marker");
        write(&malformed_marker.path().join(".git"), "not a gitdir\n");
        assert_eq!(
            WorkspaceHeader::new(malformed_marker.path().to_path_buf()).git,
            GitState::None
        );
    }

    #[test]
    fn refresh_observes_head_changes() {
        let workspace = tempdir().expect("workspace");
        let head = workspace.path().join(".git/HEAD");
        write(&head, "ref: refs/heads/main\n");
        let mut header = WorkspaceHeader::new(workspace.path().to_path_buf());
        assert_eq!(header.git, GitState::Branch("main".to_string()));

        write(&head, "ref: refs/heads/rebased\n");
        header.refresh();
        assert_eq!(header.git, GitState::Branch("rebased".to_string()));
    }

    #[test]
    fn compact_header_preserves_path_and_git_as_width_changes() {
        for git in [
            GitState::Branch("e\u{301}/用户/🧑🏽‍💻".into()),
            GitState::Detached("01234567".into()),
            GitState::None,
        ] {
            let header = rendering_header("/very/long/用户/e\u{301}cho", git);
            for width in 0..=60 {
                let buffer = render(&header, width, 1, Rect::new(0, 0, width, 1));
                let prefix = if width > WORKSPACE_PREFIX_WIDTH {
                    WORKSPACE_PREFIX
                } else {
                    ""
                };
                let (path, git) =
                    header.fitted_segments(usize::from(width) - display_width(prefix));
                if !prefix.is_empty() {
                    assert_wordmark_style(&buffer, 0, 0);
                }
                let mut expected = format!("{prefix}{path}");
                if let Some(git) = git {
                    let x = (display_width(&expected) + HEADER_GAP_WIDTH) as u16;
                    expected.push_str(&format!("  {git}"));
                    assert_eq!(buffer[(x, 0)].fg, theme().text.muted);
                }
                // Ratatui stores one blank placeholder after each wide grapheme.
                let cells = expected
                    .graphemes(true)
                    .map(|g| format!("{g}{}", " ".repeat(display_width(g).saturating_sub(1))))
                    .collect::<String>();
                assert_eq!(row_text(&buffer, 0).trim_end(), cells.trim_end(), "{width}");
                assert!((0..width).all(|x| buffer[(x, 0)].bg == theme().surfaces.canvas));
            }
        }
    }

    #[test]
    fn unicode_headers_stay_inside_clipped_rectangles_at_every_width() {
        for git in [
            GitState::None,
            GitState::Branch("用户/e\u{301}/🧑🏽‍💻/long-branch".to_string()),
            GitState::Detached("01234567".to_string()),
        ] {
            let header = rendering_header("/very/long/用户/🧑🏽‍💻/e\u{301}cho", git);
            let source = format!(
                "{WORKSPACE_PREFIX}{} {}…·",
                header.workspace_display,
                header.git.label().unwrap_or_default()
            );
            let graphemes = source.graphemes(true).collect::<Vec<_>>();
            for width in 0..=64 {
                let mut buffer = Buffer::empty(Rect::new(0, 0, 64, 3));
                for y in 0..3 {
                    for x in 0..64 {
                        buffer[(x, y)]
                            .set_char('·')
                            .set_style(Style::default().fg(Color::Blue));
                    }
                }
                let before = buffer.clone();
                let requested = Rect::new(3, 1, width, 2);
                let clipped = requested.intersection(buffer.area);
                header.render(&mut buffer, requested, ACCENT);

                let row_width = usize::from(clipped.width);
                let prefix_width = if row_width > display_width(WORKSPACE_PREFIX) {
                    display_width(WORKSPACE_PREFIX)
                } else {
                    0
                };
                let (path, git) = header.fitted_segments(row_width - prefix_width);
                let workspace_end = prefix_width + display_width(&path);
                assert!(workspace_end <= row_width);
                if let Some(git) = git {
                    let git_start = workspace_end + HEADER_GAP_WIDTH;
                    assert!(git_start + display_width(&git) <= row_width);
                    let x = clipped.x + u16::try_from(git_start).expect("Git offset");
                    assert_eq!(buffer[(x, clipped.y)].symbol(), "g");
                }

                for y in 0..3 {
                    for x in 0..64 {
                        let cell = &buffer[(x, y)];
                        if y == clipped.y && (clipped.x..clipped.right()).contains(&x) {
                            assert!(
                                graphemes.contains(&cell.symbol()),
                                "partial grapheme at width {width}, cell ({x}, {y}): {cell:?}"
                            );
                            assert_eq!(cell.bg, theme().surfaces.canvas);
                        } else {
                            assert_eq!(cell, &before[(x, y)], "width {width}, cell ({x}, {y})");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn renderer_touches_only_the_first_row_inside_a_non_zero_offset_area() {
        let header = rendering_header("/workspace", GitState::Branch("main".to_string()));
        let mut buffer = Buffer::empty(Rect::new(0, 0, 32, 3));
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                buffer
                    .cell_mut((x, y))
                    .expect("buffer cell")
                    .set_char('·')
                    .set_style(Style::default().fg(Color::Blue));
            }
        }

        header.render(&mut buffer, Rect::new(3, 1, 26, 2), ACCENT);

        for y in [0, 2] {
            assert!((0..buffer.area.width).all(|x| buffer[(x, y)].symbol() == "·"));
        }
        for x in (0..3).chain(29..32) {
            assert_eq!(buffer[(x, 1)].symbol(), "·");
            assert_eq!(buffer[(x, 1)].fg, Color::Blue);
        }
        let rendered = (3..29).map(|x| buffer[(x, 1)].symbol()).collect::<String>();
        assert!(rendered.starts_with("zevria  "));
        assert!(rendered.trim_end().ends_with("git:main"));
        assert_wordmark_style(&buffer, 3, 1);
        let git_x = 3 + 8 + "/workspace".len() as u16 + 2;
        assert_eq!(buffer[(git_x, 1)].fg, theme().text.muted);
        assert_eq!(buffer[(git_x, 1)].modifier, Modifier::empty());
    }
}
