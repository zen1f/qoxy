//! 跨平台系统字体加载（Unix 走只读 `mmap` + 单份 `Arc` 共享，避免把几十 MB TTC 复制进私有堆）

use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(target_os = "macos")]
use egui::FontTweak;
#[cfg(target_os = "macos")]
use egui::epaint::text::VariationCoords;
use egui::{FontData, FontDefinitions, FontFamily, FontId};

const MEDIUM_FAMILY: &str = "medium";
const SEMIBOLD_FAMILY: &str = "semibold";
const MONO_MEDIUM_FAMILY: &str = "mono_medium";

type FontBlob = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// 系统字体只读字节源：Unix 持只读 `mmap` 映射，非 Unix 持单份共享 `Vec<u8>`
#[cfg(unix)]
struct MappedFontFile {
    len: usize,
    ptr: *mut libc::c_void,
}

#[cfg(not(unix))]
struct MappedFontFile {
    bytes: Vec<u8>,
}

/// 系统字体包：按常规正文、中黑标签、中粗标题、等宽常规与等宽中黑分组加载
struct SystemFontBundle {
    mono: Option<FontData>,
    mono_medium: Option<FontData>,

    cjk_body: Option<FontData>,
    cjk_medium: Option<FontData>,
    cjk_semibold: Option<FontData>,
}

impl SystemFontBundle {
    /// 按当前操作系统加载静态字体（同文件多字重共享单份只读映射）
    fn load() -> Self {
        #[cfg(target_os = "macos")]
        {
            load_macos_fonts()
        }

        #[cfg(target_os = "windows")]
        {
            load_windows_fonts()
        }

        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            load_linux_fonts()
        }
    }

    /// 注册到 `egui::Context` 的默认比例、中黑、中粗与等宽字体族
    fn install(self, ctx: &egui::Context) {
        let mut fonts = FontDefinitions::default();

        if let Some(cjk_body) = self.cjk_body {
            fonts.font_data.insert("cjk_body".to_owned(), Arc::new(cjk_body));
        }
        if let Some(cjk_medium) = self.cjk_medium {
            fonts.font_data.insert("cjk_medium".to_owned(), Arc::new(cjk_medium));
        }
        if let Some(cjk_semibold) = self.cjk_semibold {
            fonts.font_data.insert("cjk_semibold".to_owned(), Arc::new(cjk_semibold));
        }
        if let Some(mono) = self.mono {
            fonts.font_data.insert("sys_mono".to_owned(), Arc::new(mono));
        }
        if let Some(mono_medium) = self.mono_medium {
            fonts.font_data.insert("sys_mono_medium".to_owned(), Arc::new(mono_medium));
        }

        if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional)
            && fonts.font_data.contains_key("cjk_body")
        {
            prop.insert(0, "cjk_body".to_owned());
        }

        let mut medium_chain = Vec::new();
        if fonts.font_data.contains_key("cjk_medium") {
            medium_chain.push("cjk_medium".to_owned());
        }
        if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
            medium_chain.extend(prop.iter().cloned());
        }
        fonts.families.insert(FontFamily::Name(Arc::from(MEDIUM_FAMILY)), medium_chain);

        let mut semibold_chain = Vec::new();
        if fonts.font_data.contains_key("cjk_semibold") {
            semibold_chain.push("cjk_semibold".to_owned());
        }
        if fonts.font_data.contains_key("cjk_medium") {
            semibold_chain.push("cjk_medium".to_owned());
        }
        if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
            semibold_chain.extend(prop.iter().cloned());
        }
        fonts.families.insert(FontFamily::Name(Arc::from(SEMIBOLD_FAMILY)), semibold_chain);

        if let Some(mono_family) = fonts.families.get_mut(&FontFamily::Monospace) {
            if fonts.font_data.contains_key("sys_mono") {
                mono_family.insert(0, "sys_mono".to_owned());
            }
            if fonts.font_data.contains_key("cjk_body") {
                mono_family.push("cjk_body".to_owned());
            }
        }

        let mut mono_medium_chain = Vec::new();
        if fonts.font_data.contains_key("sys_mono_medium") {
            mono_medium_chain.push("sys_mono_medium".to_owned());
        }
        if let Some(mono_family) = fonts.families.get(&FontFamily::Monospace) {
            mono_medium_chain.extend(mono_family.iter().filter(|name| name.as_str() != "cjk_body").cloned());
        }
        if fonts.font_data.contains_key("cjk_medium") {
            mono_medium_chain.push("cjk_medium".to_owned());
        }
        if fonts.font_data.contains_key("cjk_body") {
            mono_medium_chain.push("cjk_body".to_owned());
        }
        fonts.families.insert(FontFamily::Name(Arc::from(MONO_MEDIUM_FAMILY)), mono_medium_chain);

        ctx.set_fonts(fonts);
    }
}

#[cfg(unix)]
impl MappedFontFile {
    fn open(path: &Path) -> Option<Self> {
        use std::os::fd::AsRawFd as _;

        let file = std::fs::File::open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if len == 0 {
            return None;
        }

        // SAFETY: 对只读系统字体文件建立私有只读映射，映射生命周期内不修改内容，Drop 时成对 munmap。
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
        if ptr == libc::MAP_FAILED {
            return None;
        }

        Some(Self { len, ptr })
    }
}

#[cfg(unix)]
// SAFETY: 映射页为 PROT_READ 只读不可变区域，跨线程共享切片引用安全。
unsafe impl Send for MappedFontFile {}

#[cfg(unix)]
// SAFETY: 映射页为 PROT_READ 只读不可变区域，跨线程并发读取安全。
unsafe impl Sync for MappedFontFile {}

#[cfg(unix)]
impl AsRef<[u8]> for MappedFontFile {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: `self.ptr` 指向由 `mmap` 成功映射的 `self.len` 字节有效只读内存，且在 `self` 存活期间保持有效。
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }
}

#[cfg(unix)]
impl Drop for MappedFontFile {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` 与 `self.len` 来自配对成功的 `libc::mmap` 调用。
        unsafe {
            let _ = libc::munmap(self.ptr, self.len);
        }
    }
}

#[cfg(not(unix))]
impl MappedFontFile {
    fn open(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        (!bytes.is_empty()).then_some(Self { bytes })
    }
}

#[cfg(not(unix))]
impl AsRef<[u8]> for MappedFontFile {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// 加载当前操作系统静态字体并注册到 `egui::Context`
pub fn install(ctx: &egui::Context) {
    SystemFontBundle::load().install(ctx);
}

/// 中黑体（标签、开关，字重 500）
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(MEDIUM_FAMILY)))
}

/// 中粗体（卡片标题、按钮、模型名，字重 600/700）
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(SEMIBOLD_FAMILY)))
}

/// 等宽中黑体（输入框，字重 500）
pub fn mono_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(MONO_MEDIUM_FAMILY)))
}

fn map_font_file(path: &Path) -> Option<FontBlob> {
    MappedFontFile::open(path).map(|mapped| Arc::new(mapped) as FontBlob)
}

fn map_first_font(candidates: &[impl AsRef<Path>]) -> Option<FontData> {
    candidates.iter().find_map(|p| map_font_file(p.as_ref())).map(|blob| FontData::from_blob(blob, 0))
}

#[cfg(target_os = "macos")]
fn load_macos_fonts() -> SystemFontBundle {
    let mono = map_font_file(Path::new("/System/Library/Fonts/Menlo.ttc")).map(|blob| FontData::from_blob(blob, 0));
    let mono_medium = map_font_file(Path::new("/System/Library/Fonts/SFNSMono.ttf")).map(|blob| {
        let coords = VariationCoords::new([(b"wght", 483.535), (b"YAXS", 320.702)]);
        let tweak = FontTweak {
            coords,
            ..FontTweak::default()
        };
        FontData::from_blob(blob, 0).tweak(tweak)
    });

    if let Some(path) = find_macos_pingfang()
        && let Some(blob) = map_font_file(&path)
    {
        let bytes = (*blob).as_ref();
        let regular_idx = find_ttc_face_index(bytes, &["PingFang SC", "PingFang SC Regular", "苹方-简", "苹方-简 常规体"]).unwrap_or(0);
        let medium_idx = find_ttc_face_index(bytes, &["PingFang SC Medium", "苹方-简 中黑体"]).unwrap_or(regular_idx);
        let semibold_idx = find_ttc_face_index(bytes, &["PingFang SC Semibold", "苹方-简 中粗体"]).unwrap_or(medium_idx);

        return SystemFontBundle {
            mono,
            mono_medium,
            cjk_body: Some(FontData::from_blob(Arc::clone(&blob), regular_idx)),
            cjk_medium: Some(FontData::from_blob(Arc::clone(&blob), medium_idx)),
            cjk_semibold: Some(FontData::from_blob(blob, semibold_idx)),
        };
    }

    let fallback = map_first_font(&[
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
    ]);

    SystemFontBundle {
        mono,
        mono_medium,
        cjk_body: fallback.clone(),
        cjk_medium: fallback.clone(),
        cjk_semibold: fallback,
    }
}

#[cfg(target_os = "windows")]
fn load_windows_fonts() -> SystemFontBundle {
    let fonts_dir = windows_fonts_dir();
    let mono_paths = [fonts_dir.join("consola.ttf")];
    let body_paths = [fonts_dir.join("msyh.ttc"), fonts_dir.join("msyh.ttf"), fonts_dir.join("simhei.ttf")];
    let bold_paths = [fonts_dir.join("msyhbd.ttc")];

    let mono = map_first_font(&mono_paths);
    let cjk_body = map_first_font(&body_paths);
    let cjk_bold = map_first_font(&bold_paths).or_else(|| cjk_body.clone());

    SystemFontBundle {
        mono,
        cjk_body,
        mono_medium: None,
        cjk_medium: cjk_bold.clone(),
        cjk_semibold: cjk_bold,
    }
}

#[cfg(target_os = "windows")]
fn windows_fonts_dir() -> PathBuf {
    std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR")).map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts")
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn load_linux_fonts() -> SystemFontBundle {
    let mut cache = std::collections::HashMap::new();
    let mono_fallbacks = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    ];
    let body_fallbacks = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-ttc/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    ];
    let medium_fallbacks = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Medium.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-ttc/NotoSansCJK-Medium.ttc",
    ];
    let bold_fallbacks = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-ttc/NotoSansCJK-Bold.ttc",
    ];

    let mono = fc_match_font("monospace", &mut cache).or_else(|| map_first_font(&mono_fallbacks));
    let mono_medium = fc_match_font("monospace:weight=medium", &mut cache);
    let cjk_body = fc_match_font("sans-serif:lang=zh-cn:weight=regular", &mut cache).or_else(|| map_first_font(&body_fallbacks));
    let cjk_medium =
        fc_match_font("sans-serif:lang=zh-cn:weight=medium", &mut cache).or_else(|| map_first_font(&medium_fallbacks)).or_else(|| cjk_body.clone());
    let cjk_semibold =
        fc_match_font("sans-serif:lang=zh-cn:weight=semibold", &mut cache).or_else(|| map_first_font(&bold_fallbacks)).or_else(|| cjk_medium.clone());

    SystemFontBundle {
        mono,
        cjk_body,
        cjk_medium,
        mono_medium,
        cjk_semibold,
    }
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn fc_match_font(pattern: &str, cache: &mut std::collections::HashMap<PathBuf, FontBlob>) -> Option<FontData> {
    let args = ["--format=%{file}\t%{index}\n", pattern];
    let output = std::process::Command::new("fc-match").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8(output.stdout).ok()?;
    let line = stdout.lines().next()?.trim();
    let (raw_path, raw_index) = line.split_once('\t')?;
    if raw_path.is_empty() {
        return None;
    }

    let path = PathBuf::from(raw_path);
    let index = raw_index.trim().parse::<u32>().unwrap_or(0);
    let blob = match cache.get(&path) {
        Some(existing) => Arc::clone(existing),
        None => {
            let mapped = map_font_file(&path)?;
            cache.insert(path, Arc::clone(&mapped));
            mapped
        }
    };

    Some(FontData::from_blob(blob, index))
}

#[cfg(target_os = "macos")]
fn find_macos_pingfang() -> Option<PathBuf> {
    let direct = Path::new("/System/Library/Fonts/PingFang.ttc");
    if direct.exists() {
        return Some(direct.to_path_buf());
    }

    let assets_root = Path::new("/System/Library/AssetsV2");
    let entries = std::fs::read_dir(assets_root).ok()?;
    for group in entries.flatten() {
        let name = group.file_name();
        if !name.to_str().is_some_and(|s| s.starts_with("com_apple_MobileAsset_Font")) {
            continue;
        }
        let Ok(sub_entries) = std::fs::read_dir(group.path()) else {
            continue;
        };
        for asset in sub_entries.flatten() {
            let candidate = asset.path().join("AssetData").join("PingFang.ttc");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn find_ttc_face_index(bytes: &[u8], wanted_names: &[&str]) -> Option<u32> {
    if bytes.len() < 12 || &bytes[0..4] != b"ttcf" {
        return None;
    }

    let count = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let table_end = 12usize.checked_add((count as usize).checked_mul(4)?)?;
    if bytes.len() < table_end {
        return None;
    }

    for idx in 0..count {
        let off_pos = 12 + (idx as usize) * 4;
        let face_off = u32::from_be_bytes([bytes[off_pos], bytes[off_pos + 1], bytes[off_pos + 2], bytes[off_pos + 3]]) as usize;
        let names = read_ttf_full_names(bytes, face_off);
        if names.iter().any(|name| wanted_names.iter().any(|wanted| name == wanted)) {
            return Some(idx);
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn read_ttf_full_names(bytes: &[u8], face_off: usize) -> Vec<String> {
    let mut result = Vec::new();
    if bytes.len() < face_off + 12 {
        return result;
    }

    let num_tables = usize::from(u16::from_be_bytes([bytes[face_off + 4], bytes[face_off + 5]]));
    let mut name_table_off = None;
    for t in 0..num_tables {
        let entry = face_off + 12 + t * 16;
        if bytes.len() < entry + 16 {
            return result;
        }
        if &bytes[entry..entry + 4] == b"name" {
            name_table_off = Some(u32::from_be_bytes([bytes[entry + 8], bytes[entry + 9], bytes[entry + 10], bytes[entry + 11]]) as usize);
            break;
        }
    }

    let Some(table_off) = name_table_off else {
        return result;
    };
    if bytes.len() < table_off + 6 {
        return result;
    }

    let n_records = usize::from(u16::from_be_bytes([bytes[table_off + 2], bytes[table_off + 3]]));
    let str_storage = table_off + usize::from(u16::from_be_bytes([bytes[table_off + 4], bytes[table_off + 5]]));

    for r in 0..n_records {
        let rec = table_off + 6 + r * 12;
        if bytes.len() < rec + 12 {
            break;
        }

        let platform_id = u16::from_be_bytes([bytes[rec], bytes[rec + 1]]);
        let name_id = u16::from_be_bytes([bytes[rec + 6], bytes[rec + 7]]);
        if platform_id != 3 || name_id != 4 {
            continue;
        }

        let len = usize::from(u16::from_be_bytes([bytes[rec + 8], bytes[rec + 9]]));
        let offset = usize::from(u16::from_be_bytes([bytes[rec + 10], bytes[rec + 11]]));
        let start = str_storage + offset;
        let end = start + len;
        if bytes.len() < end || !len.is_multiple_of(2) {
            continue;
        }

        let utf16: Vec<u16> = bytes[start..end].as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        if let Ok(name) = String::from_utf16(&utf16) {
            result.push(name);
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn test_macos_mmaps_single_shared_pingfang_blob_for_three_weights() {
        let bundle = SystemFontBundle::load();
        assert!(bundle.mono.is_some(), "expected Menlo.ttc");
        assert!(bundle.mono_medium.is_some(), "expected SFNSMono.ttf");

        let body = bundle.cjk_body.as_ref().expect("expected PingFang SC Regular");
        let medium = bundle.cjk_medium.as_ref().expect("expected PingFang SC Medium");
        let semibold = bundle.cjk_semibold.as_ref().expect("expected PingFang SC Semibold");
        assert_ne!(body.index, medium.index, "regular and medium indices must differ");
        assert_ne!(medium.index, semibold.index, "medium and semibold indices must differ");
        assert!(Arc::ptr_eq(&body.font, &medium.font), "weights must share one mmap Arc");
        assert!(Arc::ptr_eq(&medium.font, &semibold.font), "weights must share one mmap Arc");

        let ctx = egui::Context::default();
        bundle.install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let p = ui.painter();
            let g1 = p.layout_no_wrap("服务配置".to_owned(), super::semibold(14.0), egui::Color32::BLACK);
            let g2 = p.layout_no_wrap("127.0.0.1:8080".to_owned(), FontId::monospace(12.0), egui::Color32::BLACK);
            let g3 = p.layout_no_wrap("127.0.0.1:8080".to_owned(), mono_medium(12.0), egui::Color32::BLACK);
            assert!(g1.mesh_bounds.is_positive());
            assert!(g2.mesh_bounds.is_positive());
            assert!(g3.mesh_bounds.is_positive());
        });
        output.textures_delta.clear();
    }
}
