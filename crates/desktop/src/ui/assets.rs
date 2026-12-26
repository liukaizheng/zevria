//! Application asset boundary, shared by native launch and the screenshot gallery.
//! Compose Kit's default bundle with just the extra icons Desktop uses.
use gpui_kit::{AssetSource, SharedString};
use std::borrow::Cow;

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Pencil,
        X,
        Keyboard,
        MessageSquare,
        Paperclip,
        Maximize2,
        Minimize2,
        Circle,
        Clock,
        CircleMinus,
        Scale,
        ListChecks,
        Wrench,
        Waypoints,
        FileDiff,
        GitBranch,
        GitGraph,
        GitCommitHorizontal,
        GitMerge,
        GitCompareArrows,
        Tag,
        Cloud,
        Archive,
        LocateFixed,
        ArrowLeftRight,
        ListFilter,
        PanelBottomClose,
        ArrowLeft,
        RotateCw,
        ChevronUp,
        UnfoldVertical,
        FoldVertical,
        FoldHorizontal,
        TextWrap,
        FolderTree,
        ChevronsDownUp,
        FileCode,
        FileImage,
        FolderSymlink,
        FileSymlink,
    ]
);

#[derive(Clone, Copy)]
pub struct AppAssets;
impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }
    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::assets::IconName;

    #[test]
    fn status_and_step_icons_are_bundled() {
        use IconName::*;

        for icon in [
            LoaderCircle,
            Check,
            CircleX,
            TriangleAlert,
            Clock,
            CircleMinus,
            Circle,
            BookOpen,
            Bot,
            ChevronDown,
            ChevronRight,
            Delete,
            Eye,
            FileText,
            Globe,
            Info,
            Keyboard,
            ListChecks,
            Paperclip,
            Replace,
            Scale,
            Search,
            SquareTerminal,
            Wrench,
            Waypoints,
            FileDiff,
            GitBranch,
            GitGraph,
            GitCommitHorizontal,
            GitMerge,
            GitCompareArrows,
            Tag,
            Cloud,
            Archive,
            LocateFixed,
            ArrowLeftRight,
            ListFilter,
            PanelBottomClose,
            ArrowLeft,
            RotateCw,
            ChevronUp,
            UnfoldVertical,
            FoldVertical,
            FoldHorizontal,
            TextWrap,
            FolderTree,
            ChevronsDownUp,
            FileCode,
            FileImage,
            FolderSymlink,
            FileSymlink,
        ] {
            let path = icon.path();
            assert!(
                AppAssets
                    .load(&path)
                    .unwrap()
                    .is_some_and(|bytes| !bytes.is_empty()),
                "missing icon asset {path}"
            );
        }
    }
}
