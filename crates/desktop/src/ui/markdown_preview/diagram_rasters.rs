//! Shared, bounded background raster cache for native Markdown diagrams.
use super::{mermaid, svg};
use gpui_kit::{
    App, AppContext as _, Entity, Global, RenderImage, SharedString, SvgRenderer, WeakEntity,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};
use tokio::sync::watch;

pub(in crate::ui) use super::svg::MAX_SVG_BYTES;

const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 128;
const MAX_PENDING: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) enum SvgProfile {
    Inline,
    Standalone,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) struct SvgKey {
    source: Arc<str>,
    scale: u32,
    profile: SvgProfile,
}

impl SvgKey {
    pub fn new(source: Arc<str>, scale: f32) -> Self {
        Self {
            source,
            scale: scale.to_bits(),
            profile: SvgProfile::Inline,
        }
    }

    pub fn standalone(source: Arc<str>, scale: f32) -> Self {
        Self {
            source,
            scale: scale.to_bits(),
            profile: SvgProfile::Standalone,
        }
    }

    pub fn request(self, cx: &mut App) -> RasterRequest {
        DiagramRasters::request(Key::Svg(self), false, cx)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Svg(SvgKey),
    Mermaid(mermaid::Key),
}

impl Key {
    fn source_len(&self) -> usize {
        match self {
            Self::Svg(key) => key.source.len(),
            Self::Mermaid(key) => key.source.len(),
        }
    }

    fn raster(&self, renderer: SvgRenderer) -> Option<Raster> {
        match self {
            Self::Svg(key) => {
                let scale = f32::from_bits(key.scale);
                match key.profile {
                    SvgProfile::Inline => svg::render_chat(&key.source, renderer, scale),
                    SvgProfile::Standalone => svg::render_document(&key.source, renderer, scale),
                }
            }
            Self::Mermaid(key) => key.raster(renderer).map(|image| {
                let size = image.size(0);
                let scale = key.scale().max(f32::EPSILON);
                Raster {
                    intrinsic_size: (
                        i32::from(size.width) as f32 / scale,
                        i32::from(size.height) as f32 / scale,
                    ),
                    image,
                    title: None,
                    description: None,
                }
            }),
        }
    }
}

pub(in crate::ui) struct Raster {
    pub image: Arc<RenderImage>,
    pub intrinsic_size: (f32, f32),
    pub title: Option<SharedString>,
    pub description: Option<SharedString>,
}

// The entity owns the bitmap and its atlas entry. The LRU and mounted previews
// share it; eviction releases only the cache's reference.
pub(in crate::ui) type RasterResult = Option<Entity<Raster>>;

pub(in crate::ui) enum RasterRequest {
    Ready(RasterResult), // Failures are cached too.
    Pending(RasterWait),
}

#[derive(Clone)]
pub(in crate::ui) enum RasterWait {
    Capacity(watch::Receiver<()>),
    Job(watch::Receiver<RasterResult>),
}

impl RasterWait {
    pub fn same_request(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Capacity(a), Self::Capacity(b)) => a.same_channel(b),
            (Self::Job(a), Self::Job(b)) => a.same_channel(b),
            _ => false,
        }
    }

    /// A completed result (including a cached failure), or a freed slot to retry.
    pub async fn finish(self) -> Option<RasterResult> {
        match self {
            Self::Capacity(mut available) => {
                let _ = available.changed().await;
                None
            }
            Self::Job(mut done) => {
                done.changed().await.ok()?;
                Some(done.borrow_and_update().clone())
            }
        }
    }
}

struct Pending {
    done: watch::Sender<RasterResult>,
    refresh_windows: bool,
}

#[derive(Default)]
struct DiagramRasters {
    entries: VecDeque<(Key, RasterResult, usize)>,
    // Reuse an evicted SVG if another preview is still displaying it. The
    // index itself does not own any bitmaps and is cleaned up on release.
    resident_svg: HashMap<SvgKey, WeakEntity<Raster>>,
    pending: HashMap<Key, Pending>,
    capacity_available: watch::Sender<()>,
    refresh_on_capacity: bool,
    bytes: usize,
}
impl Global for DiagramRasters {}

impl DiagramRasters {
    fn lookup(&mut self, key: &Key) -> Option<RasterResult> {
        let index = self
            .entries
            .iter()
            .position(|(candidate, _, _)| candidate == key)?;
        let entry = self.entries.remove(index)?;
        let value = entry.1.clone();
        self.entries.push_back(entry);
        Some(value)
    }

    fn insert(&mut self, key: Key, value: RasterResult, pixel_bytes: usize) {
        let cost = key.source_len() + pixel_bytes;
        self.entries.push_back((key, value, cost));
        self.bytes += cost;
        while self.entries.len() > MAX_CACHE_ENTRIES || self.bytes > MAX_CACHE_BYTES {
            let (_, _, cost) = self.entries.pop_front().unwrap();
            self.bytes -= cost;
        }
    }

    fn own_raster(key: &Key, raster: Raster, cx: &mut App) -> Entity<Raster> {
        let svg_key = match key {
            Key::Svg(key) => Some(key.clone()),
            Key::Mermaid(_) => None,
        };
        let handle = cx.new(|cx| {
            let id = cx.entity_id();
            let svg_key = svg_key.clone();
            cx.on_release(move |raster: &mut Raster, cx| {
                cx.drop_image(raster.image.clone(), None);
                if let Some(key) = svg_key
                    && cx.try_global::<Self>().is_some_and(|cache| {
                        cache
                            .resident_svg
                            .get(&key)
                            .is_some_and(|weak| weak.entity_id() == id)
                    })
                {
                    cx.global_mut::<Self>().resident_svg.remove(&key);
                }
            })
            .detach();
            raster
        });
        if let Some(key) = svg_key {
            cx.global_mut::<Self>()
                .resident_svg
                .insert(key, handle.downgrade());
        }
        handle
    }

    fn request(key: Key, refresh_windows: bool, cx: &mut App) -> RasterRequest {
        let cache = cx.default_global::<Self>();
        if let Some(result) = cache.lookup(&key) {
            return RasterRequest::Ready(result);
        }
        if let Key::Svg(key) = &key
            && let Some(raster) = cache.resident_svg.get(key).and_then(WeakEntity::upgrade)
        {
            return RasterRequest::Ready(Some(raster));
        }
        if let Some(pending) = cache.pending.get_mut(&key) {
            pending.refresh_windows |= refresh_windows;
            return RasterRequest::Pending(RasterWait::Job(pending.done.subscribe()));
        }
        if cache.pending.len() >= MAX_PENDING {
            // Retry as soon as *any* job frees a slot, without queuing more SVG
            // buffers or subscribing to an unrelated image result.
            cache.refresh_on_capacity |= refresh_windows;
            return RasterRequest::Pending(RasterWait::Capacity(
                cache.capacity_available.subscribe(),
            ));
        }

        let (done, receiver) = watch::channel(None);
        cache.pending.insert(
            key.clone(),
            Pending {
                done,
                refresh_windows,
            },
        );
        Self::spawn(key, cx);
        RasterRequest::Pending(RasterWait::Job(receiver))
    }

    fn spawn(key: Key, cx: &mut App) {
        let renderer = cx.svg_renderer();
        let work = cx.background_spawn({
            let key = key.clone();
            async move {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| key.raster(renderer)))
                    .ok()
                    .flatten()
            }
        });
        cx.spawn(async move |cx| {
            let raster = work.await;
            cx.update(|cx| {
                let pixel_bytes = raster
                    .as_ref()
                    .and_then(|raster| raster.image.as_bytes(0))
                    .map_or(0, <[u8]>::len);
                let raster = raster.map(|raster| Self::own_raster(&key, raster, cx));
                let cache = cx.global_mut::<Self>();
                let pending = cache.pending.remove(&key).unwrap();
                cache.insert(key, raster.clone(), pixel_bytes);
                // Deliver the exact result, even if another completion evicts
                // it before a waiting chat block has a chance to redraw.
                pending.done.send_replace(raster);
                cache.capacity_available.send_replace(());
                let refresh_on_capacity = std::mem::take(&mut cache.refresh_on_capacity);
                if pending.refresh_windows || refresh_on_capacity {
                    cx.refresh_windows();
                }
            });
        })
        .detach();
    }
}

/// Reserve a job without starting it so headless tests can reliably interact
/// with the loading state before exercising the real completion path.
#[cfg(test)]
pub(in crate::ui) fn defer_svg_raster(
    source: &str,
    scale: f32,
    cx: &mut App,
) -> impl FnOnce(&mut App) + use<> {
    let key = Key::Svg(SvgKey::new(source.into(), scale));
    let (done, _) = watch::channel(None);
    let cache = cx.default_global::<DiagramRasters>();
    assert!(
        cache
            .pending
            .insert(
                key.clone(),
                Pending {
                    done,
                    refresh_windows: false
                }
            )
            .is_none()
    );
    move |cx| DiagramRasters::spawn(key, cx)
}

#[cfg(test)]
pub(in crate::ui) fn svg_cache_counts(cx: &App) -> (usize, usize, usize) {
    let cache = cx.global::<DiagramRasters>();
    (
        cache.entries.len(),
        cache.resident_svg.len(),
        cache.pending.len(),
    )
}

pub(super) fn request_mermaid(key: mermaid::Key, cx: &mut App) -> Option<Option<Arc<RenderImage>>> {
    match DiagramRasters::request(Key::Mermaid(key), true, cx) {
        RasterRequest::Ready(raster) => Some(raster.map(|raster| raster.read(cx).image.clone())),
        RasterRequest::Pending(_) => None,
    }
}

pub(super) fn request_svg_refresh(key: SvgKey, cx: &mut App) -> Option<RasterResult> {
    match DiagramRasters::request(Key::Svg(key), true, cx) {
        RasterRequest::Ready(raster) => Some(raster),
        RasterRequest::Pending(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn svg_requests_join_pending_work_and_cache_failures_by_scale(cx: &mut TestAppContext) {
        let key = SvgKey::new("invalid SVG".into(), 1.);
        let other_scale = SvgKey::new(key.source.clone(), 2.);
        let pending = |result| match result {
            RasterRequest::Pending(done) => done,
            RasterRequest::Ready(_) => panic!("expected background work"),
        };
        let capacity = cx.update(|cx| {
            let first = pending(key.clone().request(cx));
            assert!(first.same_request(&pending(key.clone().request(cx))));
            assert!(!first.same_request(&pending(other_scale.clone().request(cx))));
            for n in 2..MAX_PENDING {
                pending(SvgKey::new(n.to_string().into(), 1.).request(cx));
            }
            let extra = SvgKey::new("wait for capacity".into(), 1.);
            let waiting = pending(extra.clone().request(cx));
            assert!(waiting.same_request(&pending(extra.clone().request(cx))));
            assert!(!waiting.same_request(&first));
            let RasterWait::Capacity(available) = waiting else {
                panic!("expected to wait for a free slot");
            };
            let cache = cx.global::<DiagramRasters>();
            assert_eq!(cache.pending.len(), MAX_PENDING);
            assert!(!cache.pending.contains_key(&Key::Svg(extra)));
            available
        });
        cx.run_until_parked();
        assert!(capacity.has_changed().unwrap());
        cx.update(|cx| {
            for key in [key, other_scale] {
                assert!(matches!(key.request(cx), RasterRequest::Ready(None)));
            }
            assert!(cx.global::<DiagramRasters>().pending.is_empty());
        });
    }

    #[gpui_kit::test]
    fn evicted_svg_is_reused_until_the_last_preview_releases_it(cx: &mut TestAppContext) {
        let svg_key = SvgKey::new("first".into(), 1.);
        let key = |source: &str| Key::Svg(SvgKey::new(source.into(), 1.));
        let (mounted, weak_image) = cx.update(|cx| {
            cx.default_global::<DiagramRasters>();
            let image = Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(1, 1),
            )]));
            let weak_image = Arc::downgrade(&image);
            let first = Key::Svg(svg_key.clone());
            let mounted = DiagramRasters::own_raster(
                &first,
                Raster {
                    image,
                    intrinsic_size: (1., 1.),
                    title: None,
                    description: None,
                },
                cx,
            );
            let cache = cx.global_mut::<DiagramRasters>();
            cache.insert(first.clone(), Some(mounted.clone()), 4);
            let second = key("second");
            cache.insert(second.clone(), None, 0);
            for n in 2..MAX_CACHE_ENTRIES {
                cache.insert(key(&n.to_string()), None, 0);
            }
            assert!(cache.lookup(&first).is_some());
            cache.insert(key("extra"), None, 0);
            assert!(cache.lookup(&second).is_none());
            for n in 0..MAX_CACHE_ENTRIES - 2 {
                cache.insert(key(&format!("new{n}")), None, 0);
            }
            cache.insert(key("last"), None, 0);
            assert!(cache.lookup(&first).is_none());
            assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
            let RasterRequest::Ready(Some(reused)) = svg_key.clone().request(cx) else {
                panic!("expected reuse of the mounted bitmap outside the LRU");
            };
            assert_eq!(reused, mounted);
            (mounted, weak_image)
        });
        assert!(weak_image.upgrade().is_some());
        cx.update(|_| drop(mounted));
        assert!(weak_image.upgrade().is_none());
        cx.update(|cx| {
            assert!(
                !cx.global::<DiagramRasters>()
                    .resident_svg
                    .contains_key(&svg_key)
            )
        });
    }
}
