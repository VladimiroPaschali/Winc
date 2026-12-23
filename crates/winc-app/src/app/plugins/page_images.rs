//! 插件页面中的图片：按内容散列缓存解码结果，在后台线程解码和按显示大小绘制，释放屏幕之外
//! 的数据，要用时从保留的字节重新解码。
//!
//! 排版只需要图片的宽高，绘制只需要显示大小的像素。图片的槽位按内容散列命名，不同插件、不同
//! 页面、不同节点中相同的图片共用一个槽位，矢量图的 `currentColor` 在解析时定下，槽位名里
//! 带着颜色。

use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex, OnceLock, PoisonError,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};

use winc_editor::DocumentId;
use winc_preview::image::{self, Picture, Pixels};
use winc_preview::svg;
use winc_typeset::ImageSlot;

use crate::app::plugins::code::CodeProcesses;
use crate::app::plugins::pages::{Blob, MAX_PIXELS, MediaSource, PluginPages};
use crate::app::preview::images::system_glyphs;
use crate::app::{App, UserEvent};
use crate::winc::WindowProxy;

/// 每张图保留的不同显示大小的数量。
pub(super) const SIZES: usize = 4;
/// 同时提交的解码和绘制任务总数。
pub(super) const JOBS: usize = 4;

/// 位图按内容散列索引，矢量图还计入前景色。
pub(crate) type ImageId = u128;

/// 一帧登记的各尺寸像素合计最多占用 128 MiB。
pub(super) const PIXEL_BYTES: usize = 128 << 20;

impl MediaSource {
    /// 排版和绘制共用同一份图片，只有交给后台时才需要持有字节。
    fn resolve<'a>(
        &'a self,
        doc: DocumentId,
        pages: &'a PluginPages,
        code: &'a CodeProcesses,
    ) -> Option<&'a Blob> {
        match self {
            Self::Blob(blob) => Some(blob),
            Self::Key(key, svg) => code
                .page_assets(pages.get(doc)?)?
                .get(key)
                .filter(|blob| !svg || blob.mime == "image/svg+xml"),
        }
    }
}

/// 低 32 位保存 SVG 解码所用的前景色，位图不依赖主题。
fn image_id(blob: &Blob, c: cpui_render::Color) -> ImageId {
    let colour = if blob.mime == "image/svg+xml" {
        u32::from_be_bytes([c.r, c.g, c.b, c.a].map(|v| (v * 255.0).round() as u8))
    } else {
        0
    };
    (u128::from(blob.hash) << 32) | u128::from(colour)
}

/// 后台任务的结果。
enum Done {
    Painted,
    /// 槽位、解码结果。
    Loaded(ImageId, Result<Arc<Picture>, String>),
    /// 槽位、按显示大小（物理像素）绘制的像素。
    Drawn(ImageId, Arc<Pixels>),
    /// 槽位、未能绘制的大小：重新解码失败。
    Undrawn(ImageId, (u32, u32)),
}

/// 插件页面中图片的槽位和后台解码。
pub(crate) struct PageImages {
    /// 各槽位。
    slots: HashMap<ImageId, ImageSlot>,
    /// 本帧可提交的解码候选，优先给已知尺寸的图片绘制像素。
    pending: Vec<(ImageId, Blob)>,
    /// 当前布局中需要尺寸的图片，按文档登记。
    layouts: HashMap<DocumentId, HashSet<ImageId>>,
    docs: HashSet<DocumentId>,
    shown: HashMap<ImageId, [(u32, u32); SIZES]>,
    remaining: usize,
    /// 上帧显示、刚加载或不再参与排版的图片，只有这些槽位需要核对。
    release: HashSet<ImageId>,
    /// 已交给后台的解码任务。
    loading: HashSet<ImageId>,
    jobs: usize,
    painting: OnceLock<Arc<AtomicUsize>>,
    sender: mpsc::Sender<Done>,
    receiver: mpsc::Receiver<Done>,
}

impl std::fmt::Debug for PageImages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageImages")
            .field("slots", &self.slots.len())
            .finish_non_exhaustive()
    }
}

impl Default for PageImages {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            slots: HashMap::new(),
            pending: Vec::new(),
            layouts: HashMap::new(),
            docs: HashSet::new(),
            shown: HashMap::new(),
            remaining: PIXEL_BYTES,
            release: HashSet::new(),
            loading: HashSet::new(),
            jobs: 0,
            painting: Default::default(),
            sender,
            receiver,
        }
    }
}

/// 插件图片解码与绘制专用线程池，避免占满全局保存/IO 工作池。
fn spawn_image_work(task: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    static POOL: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let tx = POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for index in 0..2 {
            let rx = Arc::clone(&rx);
            let _ = std::thread::Builder::new()
                .name(format!("winc-plugin-image-{index}"))
                .spawn(move || {
                    loop {
                        let job = rx.lock().unwrap_or_else(PoisonError::into_inner).recv();
                        match job {
                            Ok(job) => job(),
                            Err(_) => break,
                        }
                    }
                });
        }
        tx
    });
    let _ = tx.send(Box::new(task));
}

/// 解码 `source` 中的图片。
fn decode(path: ImageId, source: &Blob) -> Result<Picture, String> {
    if source.mime == "image/svg+xml" {
        let text = std::str::from_utf8(&source.bytes).map_err(|e| e.to_string())?;
        return svg::load_tinted(
            text,
            None,
            Some(system_glyphs()),
            (path as u32).to_be_bytes(),
        );
    }
    image::load_bytes_within(&source.bytes, MAX_PIXELS)
}

impl PageImages {
    fn start(&mut self, proxy: Option<&WindowProxy>) {
        // 绘制任务可能已占用部分名额，剩余图片在下一帧仍可见时重新登记。
        for (path, source) in self.pending.drain(..).take(JOBS - self.jobs) {
            self.loading.insert(path);
            let (sender, proxy) = (self.sender.clone(), proxy.cloned());
            self.jobs += 1;
            spawn_image_work(move || {
                let result = decode(path, &source).map(Arc::new);
                if sender.send(Done::Loaded(path, result)).is_ok()
                    && let Some(proxy) = proxy
                {
                    let _ = proxy.send_event(UserEvent::ImageReady);
                }
            });
        }
    }

    /// 请求把槽位 `path` 的图片按 `size`（物理像素）绘制：已有这个大小的像素或正在绘制时不提交。
    /// 解码结果已经释放时先从保留的字节重新解码。
    fn request_pixels(
        &mut self,
        path: &ImageId,
        size: (u32, u32),
        source: &Blob,
        proxy: Option<&WindowProxy>,
    ) {
        let bytes = size.0 as usize * size.1 as usize * 4;
        let Some(left) = self.remaining.checked_sub(bytes) else {
            return;
        };
        let sizes = self.shown.entry(*path).or_default();
        if sizes.contains(&size) {
            return;
        }
        let Some(slot) = sizes.iter_mut().find(|s| **s == (0, 0)) else {
            return;
        };
        self.remaining = left;
        *slot = size;
        let slot = self.slots.entry(*path).or_insert(ImageSlot::Loading);
        if matches!(slot, ImageSlot::Loading)
            && sizes[0] == size
            && self.jobs + self.pending.len() < JOBS
            && !self.loading.contains(path)
        {
            self.pending.push((*path, source.clone()));
        }
        let ImageSlot::Ready {
            picture,
            pixels,
            drawing,
            ..
        } = slot
        else {
            return;
        };
        if pixels.iter().any(|p| (p.width, p.height) == size) {
            return;
        }
        if !drawing.is_empty() || self.jobs >= JOBS {
            return;
        }
        self.jobs += 1;
        drawing.push(size);
        let picture = picture.take();
        let (sender, path) = (self.sender.clone(), *path);
        let proxy = proxy.cloned();
        let source = source.clone();
        spawn_image_work(move || {
            let picture = picture.map_or_else(|| decode(path, &source).map(Arc::new), Ok);
            let done = match picture {
                Ok(picture) => Done::Drawn(path, Arc::new(picture.render(size.0, size.1))),
                Err(_) => Done::Undrawn(path, size),
            };
            if sender.send(done).is_ok()
                && let Some(proxy) = proxy
            {
                let _ = proxy.send_event(UserEvent::ImageReady);
            }
        });
    }

    /// 接收后台完成的结果，返回是否有变化。
    fn poll(&mut self, layouts: &mut crate::plugin_page::PageLayouts) -> bool {
        if self.jobs == 0
            && self
                .painting
                .get()
                .is_none_or(|n| n.load(Ordering::Acquire) == 0)
        {
            return false;
        }
        let mut changed = false;
        while let Ok(done) = self.receiver.try_recv() {
            changed = true;
            if !matches!(done, Done::Painted) {
                self.jobs -= 1;
            }
            match done {
                Done::Painted => {
                    if let Some(n) = self.painting.get() {
                        n.fetch_sub(1, Ordering::Release);
                    }
                }
                Done::Loaded(path, result) => {
                    self.loading.remove(&path);
                    // 读取期间槽位已被去掉，丢弃结果。
                    if !matches!(self.slots.get(&path), Some(ImageSlot::Loading)) {
                        continue;
                    }
                    let slot = match result {
                        Ok(picture) => ImageSlot::Ready {
                            width: picture.width,
                            height: picture.height,
                            density: picture.density,
                            picture: Some(picture),
                            pixels: Vec::new(),
                            drawing: Vec::new(),
                        },
                        Err(_) => ImageSlot::Failed,
                    };
                    layouts.invalidate_image(path);
                    self.release.insert(path);
                    self.slots.insert(path, slot);
                }
                Done::Drawn(path, drawn) => {
                    if let Some(ImageSlot::Ready {
                        pixels, drawing, ..
                    }) = self.slots.get_mut(&path)
                    {
                        let size = (drawn.width, drawn.height);
                        if !drawing.contains(&size) {
                            continue;
                        }
                        self.release.insert(path);
                        drawing.retain(|&d| d != size);
                        pixels.retain(|p| (p.width, p.height) != size);
                        pixels.insert(0, drawn);
                        pixels.truncate(SIZES);
                    }
                }
                Done::Undrawn(path, size) => {
                    if let Some(ImageSlot::Ready { drawing, .. }) = self.slots.get_mut(&path) {
                        drawing.retain(|&d| d != size);
                    }
                }
            }
        }
        changed
    }

    /// 所有窗格和侧栏都绘制完后统一释放像素，避免不同页面互相清除缓存。
    fn finish(
        &mut self,
        proxy: Option<&WindowProxy>,
        layouts: &mut crate::plugin_page::PageLayouts,
    ) {
        self.layouts.retain(|doc, paths| {
            if self.docs.contains(doc) {
                return true;
            }
            self.release.extend(paths.drain());
            false
        });
        self.docs.clear();
        for path in self.release.drain() {
            let shown = self.shown.contains_key(&path);
            if !shown && !self.layouts.values().any(|paths| paths.contains(&path)) {
                if self.slots.remove(&path).is_some() {
                    layouts.invalidate_image(path);
                }
                continue;
            }
            if let Some(ImageSlot::Ready {
                picture, pixels, ..
            }) = self.slots.get_mut(&path)
            {
                pixels.retain(|px| {
                    self.shown
                        .get(&path)
                        .is_some_and(|sizes| sizes.contains(&(px.width, px.height)))
                });
                *picture = None;
            }
        }
        self.start(proxy);
        self.release
            .extend(self.shown.drain().map(|(path, _)| path));
        self.remaining = PIXEL_BYTES;
    }
}

/// 页面绘制任务共享窗口额度，后台结果通过原有图片事件唤醒窗口。
pub(crate) struct Painting {
    count: Arc<AtomicUsize>,
    sender: mpsc::Sender<Done>,
    proxy: Option<WindowProxy>,
}
impl Painting {
    /// 是否还有空闲的后台任务位置。
    pub(crate) fn available(&self) -> bool {
        self.count.load(Ordering::Acquire) < JOBS
    }
    /// 任务满额时等上一个结果唤醒窗口后重试。
    pub(crate) fn start(&self, task: impl FnOnce() + Send + 'static) -> bool {
        if !self.available() {
            return false;
        }
        self.count.fetch_add(1, Ordering::Release);
        let sender = self.sender.clone();
        let proxy = self.proxy.clone();
        spawn_image_work(move || {
            task();
            if sender.send(Done::Painted).is_ok()
                && let Some(proxy) = proxy
            {
                let _ = proxy.send_event(UserEvent::ImageReady);
            }
        });
        true
    }
}

impl App {
    /// 按需取得代码着色与批注绘制共用的任务入口。
    pub(crate) fn page_painting(&self) -> Option<Painting> {
        let images = &self.plugins.as_ref()?.images;
        Some(Painting {
            count: images.painting.get_or_init(Default::default).clone(),
            sender: images.sender.clone(),
            proxy: self.link.proxy.clone(),
        })
    }

    /// 解析排版用的图片槽位名。
    pub(crate) fn page_image_id(&self, doc: DocumentId, source: &MediaSource) -> Option<ImageId> {
        let plugins = self.plugins.as_ref()?;
        let blob = source.resolve(doc, &plugins.pages, &plugins.code)?;
        Some(image_id(blob, self.palette.text))
    }

    /// 记录本帧显示的页面，在重排或页面重新出现后更新依赖的图片。
    pub(crate) fn page_image_layout(
        &mut self,
        layout: &crate::plugin_page::PageLayout,
        rebuilt: bool,
    ) {
        let Some(plugins) = self.plugins.as_mut() else {
            return;
        };
        let doc = layout.doc;
        plugins.images.docs.insert(doc);
        if !rebuilt && plugins.images.layouts.contains_key(&doc) {
            return;
        }
        let paths = layout
            .blocks
            .iter()
            .flat_map(|block| block.laid.images.keys().copied())
            .collect();
        let images = &mut plugins.images;
        if let Some(old) = images.layouts.insert(doc, paths)
            && let Some(current) = images.layouts.get(&doc)
        {
            images
                .release
                .extend(old.into_iter().filter(|path| !current.contains(path)));
        }
    }

    /// 登记本帧用到的显示尺寸，缺少像素时直接从当前页面取图片字节。
    pub(crate) fn request_page_pixels(
        &mut self,
        doc: DocumentId,
        media: &MediaSource,
        size: (u32, u32),
    ) -> Option<ImageId> {
        let plugins = self.plugins.as_mut()?;
        let blob = media.resolve(doc, &plugins.pages, &plugins.code)?;
        let path = image_id(blob, self.palette.text);
        plugins
            .images
            .request_pixels(&path, size, blob, self.link.proxy.as_ref());
        Some(path)
    }

    /// 在全部页面绘制完毕后释放不可见的图片，更新播放中的动画。
    pub(crate) fn finish_page_frame(&mut self) {
        let Some(plugins) = self.plugins.as_mut() else {
            return;
        };
        if !plugins.images.layouts.is_empty() || !plugins.images.slots.is_empty() {
            plugins
                .images
                .finish(self.link.proxy.as_ref(), &mut self.preview.pages);
        }
        plugins.timers.finish(&mut plugins.pages);
        self.finish_document_frame();
        if self.preview.pages.finish() {
            self.request_redraw();
        }
    }

    /// 接收后台完成的页面图片，有变化时重绘。
    pub(crate) fn poll_page_images(&mut self) {
        if let Some(plugins) = self.plugins.as_mut()
            && plugins.images.poll(&mut self.preview.pages)
        {
            self.request_redraw();
        }
    }

    /// 页面图片的槽位。
    pub(crate) fn page_image_slots(&self) -> Option<&HashMap<ImageId, ImageSlot>> {
        Some(&self.plugins.as_ref()?.images.slots)
    }
}
