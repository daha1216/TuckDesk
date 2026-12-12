//! Isolated `--sandbox-demo` workspace seeder (never touches live user data).

use chrono::Utc;
use std::fs;
use std::path::{Path, PathBuf};
use tuckpane_core::{documents::*, models::*};
use tuckpane_win32::display::primary_display;
use uuid::Uuid;
#[derive(Debug, Clone)]
pub struct SandboxDemoFixture {
    pub root: PathBuf,
    pub paths: AppPaths,
    pub demo_note_path: PathBuf,
    pub demo_todo_path: PathBuf,
}
const PLAN_MD: &str = "# 本周计划\n\n- 整理工作文档\n- 归档项目资料\n- 更新设计草图\n";
const WORK_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64' width='64' height='64'><rect x='6' y='6' width='52' height='52' rx='12' fill='#EBF2FF' stroke='#2563EB' stroke-width='3'/><path d='M18 44 C 24 20, 40 20, 46 44' fill='none' stroke='#2563EB' stroke-width='3.5' stroke-linecap='round'/><circle cx='18' cy='44' r='3.5' fill='#2563EB'/><circle cx='46' cy='44' r='3.5' fill='#2563EB'/></svg>";
const ARCHIVE_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64' width='64' height='64'><rect x='8' y='8' width='48' height='48' rx='10' fill='#EEF4FF' stroke='#2563EB' stroke-width='3'/><path d='M20 42 C 26 22, 38 22, 44 42' fill='none' stroke='#2563EB' stroke-width='3.5' stroke-linecap='round'/></svg>";
const NOTE_HTML: &str = "<p><b>欢迎使用 TuckDesk</b></p><p>在抽屉标题上滚动鼠标滚轮，切换「工作文档」和「项目资料」。</p><p>点放大镜可以查找当前抽屉里的文件，也可以切换到全部抽屉。</p>";
const ARCHIVE_HTML: &str = "<p><b>速记</b></p><p>会议前整理项目资料和设计草图。</p>";
const FROST: &str = "为抽屉设置独立颜色，或在设置中心调整默认材质。\n";
const REQ_CSV: &str = "任务,负责人,进度\n周报,设计组,完成\n海报,策划组,待审核\n";
const KEYS_TXT: &str = "在抽屉标题栏上滚动鼠标滚轮即可切换标签。\n";
const ICON_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='32' height='32'/>";
const CLIP_TXT: &str = "拖入此处即可在任意全屏应用边缘快速中转。\n";
fn mk_note(dir: &Path, title: &str, theme: NoteTheme, html: &str) -> Result<PathBuf, String> {
    let mut doc = PortableNoteDocument::default();
    (doc.theme, doc.show_ruled_lines, doc.html) = (theme, true, html.into());
    DocumentStore::create_note(dir, title, &doc).map_err(|e| e.to_string())
}
pub fn prepare_sandbox_demo(explicit_root: Option<PathBuf>) -> Result<SandboxDemoFixture, String> {
    let root = explicit_root.unwrap_or_else(unique_sandbox_root);
    let paths = AppPaths::from_test_root(&root);
    paths.ensure_created().map_err(|e| e.to_string())?;
    let (dev, ww, wh) = match primary_display() {
        Ok(d) => {
            let (s, wa) = (d.scale_factor().max(1.0), d.work_area);
            (
                d.device_name,
                f64::from(wa.width()) / s,
                f64::from(wa.height()) / s,
            )
        }
        Err(_) => (r"\\.\DISPLAY1".into(), 1920.0, 1040.0),
    };
    let pos = |x_dip, y_dip| WidgetPosition {
        monitor_device: dev.clone(),
        x_dip,
        y_dip,
        saved_work_area_width_dip: ww,
        saved_work_area_height_dip: wh,
    };
    let now = Utc::now();
    let mk = |name, files: &[(&str, &str)], sub: Option<&str>, pm, em, cm| -> Result<_, String> {
        let id = Uuid::new_v4();
        let rel = AppPaths::create_storage_relative_path(name, id);
        let dir = paths
            .resolve_relative_storage_path(&rel)
            .map_err(|e| e.to_string())?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for (f, b) in files {
            fs::write(dir.join(f), b.as_bytes()).map_err(|e| e.to_string())?;
        }
        if let Some(s) = sub {
            fs::create_dir_all(dir.join(s)).map_err(|e| e.to_string())?;
        }
        let mut o = OrganizerDefinition::default();
        (o.id, o.name, o.created_at_utc) = (id, name.into(), now);
        (o.placement_mode, o.expansion_mode, o.expanded_content_mode) = (pm, em, cm);
        (o.storage_relative_path, o.storage_owned_by_app) = (rel, true);
        Ok((o, dir))
    };
    let f0 = [
        ("项目计划.md", PLAN_MD),
        ("架构纪要.txt", FROST),
        ("设计草图.svg", WORK_SVG),
        ("需求清单.csv", REQ_CSV),
    ];
    let f1 = [
        ("读书笔记.txt", "笔记和清单都可以独立打开。\n"),
        ("配色规范.json", "{\"accent\":\"#4C8DFF\"}\n"),
        ("标签切换.txt", KEYS_TXT),
    ];
    let f2 = [
        ("浅色玻璃规范.txt", "Spatial Frost Light\n"),
        ("深色黑曜规范.txt", "Obsidian Precision Dark\n"),
        ("图标栅格.svg", ICON_SVG),
    ];
    let f3 = [("中转站指南.txt", CLIP_TXT)];
    let f4 = [
        ("会议记录.txt", "周五下午讨论设计稿。\n"),
        ("参考资料.txt", "项目资料和设计草图\n"),
        ("矢量图标.svg", ARCHIVE_SVG),
    ];
    use {
        OrganizerExpandedContentMode as CM, OrganizerExpansionMode as EM,
        OrganizerPlacementMode as PM,
    };
    let (mut o0, d0) = mk(
        "工作文档",
        &f0,
        Some("方案草稿"),
        PM::Floating,
        EM::AlwaysExpanded,
        CM::Icon,
    )?;
    let (mut o1, _) = mk("随手记", &f1, None, PM::Floating, EM::Collapsible, CM::Icon)?;
    let (mut o2, _) = mk(
        "设计素材",
        &f2,
        None,
        PM::Floating,
        EM::Collapsible,
        CM::CompactList,
    )?;
    let (mut o3, _) = mk(
        "右侧中转站",
        &f3,
        None,
        PM::Station,
        EM::Collapsible,
        CM::Icon,
    )?;
    let (mut o4, d4) = mk(
        "项目资料",
        &f4,
        Some("项目资料"),
        PM::Floating,
        EM::Collapsible,
        CM::Icon,
    )?;
    (o0.layout.rows, o0.layout.columns, o0.position) = (3, 3, Some(pos(48.0, 48.0)));
    (o1.layout.rows, o1.layout.columns, o1.position) = (2, 3, Some(pos(380.0, 48.0)));
    (o2.position, o3.dock_edge) = (Some(pos(380.0, 196.0)), OrganizerDockEdge::Right);
    let demo_note_path = mk_note(&d0, "欢迎使用 TuckDesk", NoteTheme::RainBlue, NOTE_HTML)?;
    let mut done = PortableTodoTask::new("打开 TuckDesk 示例桌面".into());
    (done.done, done.completed_at_utc) = (true, Some(now));
    let todo = PortableTodoDocument {
        theme: NoteTheme::SunYellow,
        tasks: vec![
            PortableTodoTask::new("切换到「项目资料」标签".into()),
            PortableTodoTask::new("点放大镜，搜索「草图」".into()),
            PortableTodoTask::new("在设置中心切换为壁纸磨砂".into()),
            done,
        ],
        ..PortableTodoDocument::default()
    };
    let demo_todo_path =
        DocumentStore::create_todo(&d0, "今日工作清单", &todo).map_err(|e| e.to_string())?;
    let archive_note = mk_note(&d4, "速记便签", NoteTheme::SunYellow, ARCHIVE_HTML)?;
    let archive_rel = archive_note.file_name().map_or_else(
        || "速记便签.tucknote".into(),
        |s| s.to_string_lossy().into_owned(),
    );
    o4.position = o0.position.clone();
    let base = ["会议记录.txt", "参考资料.txt", "矢量图标.svg", "项目资料"];
    o4.item_order = base
        .into_iter()
        .map(String::from)
        .chain([archive_rel])
        .collect();
    let mut state = NewUserDefaults::create_state();
    state
        .extensions
        .tab_groups
        .insert(o0.id, vec![o0.id, o4.id]);
    let station_id = o3.id;
    state.organizers = vec![o0, o1, o2, o3, o4];
    state.stage_content(
        station_id,
        vec![
            StationEntry {
                id: Uuid::new_v4(),
                content: StationContent::Text("周五开会前确认方案和设计草图".into()),
            },
            StationEntry {
                id: Uuid::new_v4(),
                content: StationContent::Reference(d0.join("设计草图.svg")),
            },
            StationEntry {
                id: Uuid::new_v4(),
                content: StationContent::Text("https://github.com/daha1216/TuckDesk".into()),
            },
        ],
    );
    StateStore::new(paths.clone())
        .save(&state)
        .map_err(|e| e.to_string())?;
    Ok(SandboxDemoFixture {
        root,
        paths,
        demo_note_path,
        demo_todo_path,
    })
}
fn unique_sandbox_root() -> PathBuf {
    let ep = std::time::UNIX_EPOCH;
    let ts = std::time::SystemTime::now()
        .duration_since(ep)
        .unwrap_or_default()
        .as_millis();
    std::env::temp_dir().join(format!("tuckpane-sandbox-demo-{}-{ts}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_demo_seeds_isolated_organizers_and_documents() {
        let dir = unique_sandbox_root();
        let f = prepare_sandbox_demo(Some(dir.clone())).expect("prepare");
        let s = StateStore::new(f.paths.clone()).load().expect("load");
        assert!(f.paths.is_test_mode && s.organizers.len() == 5);
        assert!(
            DocumentStore::load_note(&f.demo_note_path).is_ok()
                && DocumentStore::load_todo(&f.demo_todo_path).is_ok()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
