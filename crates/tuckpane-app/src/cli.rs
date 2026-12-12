//! CLI parser extending `LaunchRequest` with sandbox, theme, and screenshot flags.

use std::{ffi::OsString, path::PathBuf};
use tuckpane_ui::AppearancePreference as Appear;
use tuckpane_win32::single_instance::{
    LaunchRequest, PrimaryLaunchAction, clean_shell_path_arg, parse_cli_args,
};
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppCliOptions {
    pub launch: LaunchRequest,
    pub sandbox_demo: bool,
    pub screenshot_dir: Option<PathBuf>,
    pub capture_console_tabs: bool,
    pub theme_override: Option<Appear>,
}
impl AppCliOptions {
    pub fn from_env() -> Self {
        Self::parse(std::env::args_os().skip(1))
    }
    pub fn parse<I: IntoIterator<Item = S>, S: Into<OsString>>(args: I) -> Self {
        let raw: Vec<OsString> = args.into_iter().map(Into::into).collect();
        let mut o = Self {
            launch: parse_cli_args(raw.iter().cloned()),
            ..Self::default()
        };
        let ss: Vec<_> = raw
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let mut i = 0;
        while i < ss.len() {
            let a = ss[i].trim();
            if a.eq_ignore_ascii_case("--sandbox-demo") {
                o.sandbox_demo = true;
            } else if a.eq_ignore_ascii_case("--capture-console-tabs") {
                o.capture_console_tabs = true;
            } else if let Some(v) = flag(&ss, &mut i, "--screenshot-dir")
                .or_else(|| flag(&ss, &mut i, "--capture-screenshots"))
            {
                o.screenshot_dir = clean_shell_path_arg(v).or(o.screenshot_dir);
            } else if let Some(v) = flag(&ss, &mut i, "--theme") {
                o.theme_override = match v.trim().to_ascii_lowercase().as_str() {
                    "light" => Some(Appear::Light),
                    "dark" => Some(Appear::Dark),
                    "system" => Some(Appear::System),
                    _ => None,
                };
            }
            i += 1;
        }
        o
    }
    #[inline]
    pub fn primary_action(&self) -> PrimaryLaunchAction {
        self.launch.primary_action()
    }
}
fn flag<'a>(args: &'a [String], i: &mut usize, name: &str) -> Option<&'a str> {
    let a = args.get(*i)?.trim();
    if a.eq_ignore_ascii_case(name) {
        *i += 1;
        return args.get(*i).map(String::as_str);
    }
    let n = name.len();
    let eq = a.get(..n)?.eq_ignore_ascii_case(name) && a.as_bytes().get(n) == Some(&b'=');
    eq.then(|| a.split_once('=').map(|(_, value)| value))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_keeps_selected_documents_together_without_opening_them() {
        let opts = AppCliOptions::parse([
            "--collect",
            r#""C:\目录 名\文件.txt""#,
            r"C:\目录 名\文件.TXT",
            r"C:\目录 名\任务.tucktodo",
            "--collect",
            r"C:\更多.png",
            "--startup",
        ]);
        assert_eq!(
            opts.primary_action(),
            PrimaryLaunchAction::Collect(vec![
                PathBuf::from(r"C:\目录 名\文件.txt"),
                PathBuf::from(r"C:\目录 名\任务.tucktodo"),
                PathBuf::from(r"C:\更多.png")
            ])
        );
        assert!(opts.launch.note_files.is_empty());
        assert!(opts.launch.is_startup);
    }

    #[test]
    fn desktop_commands_and_forwarded_commands_are_identical() {
        use PrimaryLaunchAction as A;
        for (flag, expected) in [
            ("--create-organizer", A::CreateOrganizer),
            ("--create-note", A::CreateNote),
            ("--create-todo", A::CreateTodo),
            ("--organize-desktop", A::OrganizeDesktop),
            (
                r#"--create-todo-in="C:\待办 文件夹""#,
                A::CreateTodoIn(r"C:\待办 文件夹".into()),
            ),
        ] {
            assert_eq!(AppCliOptions::parse([flag]).primary_action(), expected);
            assert_eq!(parse_cli_args([flag]).primary_action(), expected);
        }
        assert_eq!(
            AppCliOptions::parse(["--create-todo-in", r"C:\日本語"]).primary_action(),
            A::CreateTodoIn(r"C:\日本語".into())
        );
        assert_eq!(
            AppCliOptions::parse(["--create-todo-in", "--smoke-check"]).primary_action(),
            A::SmokeCheck
        );
    }

    #[test]
    fn parses_sandbox_theme_screenshots_and_equals_forms() {
        let o1 = AppCliOptions::parse([
            "--sandbox-demo",
            "--theme",
            "dark",
            "--capture-screenshots",
            r"C:\Temp\s",
            "--capture-console-tabs",
            "--search",
        ]);
        assert!(
            o1.sandbox_demo && o1.capture_console_tabs && o1.theme_override == Some(Appear::Dark)
        );
        assert!(
            o1.screenshot_dir == Some(r"C:\Temp\s".into())
                && o1.primary_action() == PrimaryLaunchAction::Search
        );
        let o2 = AppCliOptions::parse([
            "--smoke-check",
            "--theme=light",
            r"--screenshot-dir=C:\Temp\o",
        ]);
        assert!(
            !o2.sandbox_demo
                && o2.theme_override == Some(Appear::Light)
                && o2.screenshot_dir == Some(r"C:\Temp\o".into())
        );
        assert_eq!(o2.primary_action(), PrimaryLaunchAction::SmokeCheck);
    }
}
