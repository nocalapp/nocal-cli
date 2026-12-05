use super::*;
use crate::update::tests::TempDir;

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn question_counts() {
    assert_eq!(question_count(0, false), "No questions");
    assert_eq!(question_count(1, true), "One question");
    assert_eq!(question_count(3, false), "Three questions");
    assert_eq!(question_count(3, true), "Up to three questions");
    assert_eq!(question_count(6, false), "Six questions");
    assert_eq!(question_count(7, true), "Up to seven questions");
    assert_eq!(question_count(8, false), "undefined");
    assert_eq!(question_count(8, true), "Up to ");

    // sign in, completion file and rc line: the rc line waits on the file.
    assert_eq!(
        count_questions(false, true, true, true, false, false, false, false),
        (3, true)
    );
    // The completion file is there already: the rc line is sure to be asked.
    assert_eq!(
        count_questions(false, false, false, true, true, false, false, false),
        (1, false)
    );
    // From npx, a skipped install skips the questions after it.
    assert_eq!(
        count_questions(true, false, false, false, false, true, false, false),
        (2, true)
    );
    assert_eq!(
        count_questions(true, true, false, false, false, false, true, false),
        (3, false)
    );
    // The desktop app question counts too.
    assert_eq!(
        count_questions(false, true, false, false, false, false, false, true),
        (2, false)
    );
}

#[test]
fn completion_plans() {
    let home = Path::new("/h");
    let zsh = completion_plan(&env(&[("SHELL", "/bin/zsh")]), home, "darwin").unwrap();
    assert_eq!(zsh.file, PathBuf::from("/h/.zfunc/_nocal"));
    let rc = zsh.rc.unwrap();
    assert_eq!(rc.file, PathBuf::from("/h/.zshrc"));
    assert_eq!(
        rc.line,
        "fpath+=(\"$HOME/.zfunc\"); autoload -Uz compinit && compinit"
    );
    let zdot =
        completion_plan(&env(&[("SHELL", "zsh"), ("ZDOTDIR", "/z")]), home, "linux").unwrap();
    assert_eq!(zdot.rc.unwrap().file, PathBuf::from("/z/.zshrc"));

    let bash = completion_plan(&env(&[("SHELL", "/usr/bin/bash")]), home, "darwin").unwrap();
    assert_eq!(
        bash.file,
        PathBuf::from("/h/.local/share/bash-completion/completions/nocal")
    );
    let rc = bash.rc.unwrap();
    assert_eq!(rc.file, PathBuf::from("/h/.bash_profile"));
    // The rc line spells the path with the host's separator, and a real
    // run only makes a bash plan on a Unix host (win32 gets none), so the
    // line is checked there only.
    #[cfg(unix)]
    assert_eq!(
        rc.line,
        "source \"$HOME/.local/share/bash-completion/completions/nocal\""
    );
    let linux = completion_plan(
        &env(&[("SHELL", "/bin/bash"), ("XDG_DATA_HOME", "/data")]),
        home,
        "linux",
    )
    .unwrap();
    let rc = linux.rc.unwrap();
    assert_eq!(rc.file, PathBuf::from("/h/.bashrc"));
    #[cfg(unix)]
    assert_eq!(
        rc.line,
        "source \"/data/bash-completion/completions/nocal\""
    );

    let fish = completion_plan(&env(&[("SHELL", "/usr/bin/fish")]), home, "linux").unwrap();
    assert_eq!(
        fish.file,
        PathBuf::from("/h/.config/fish/completions/nocal.fish")
    );
    assert!(fish.rc.is_none());

    assert!(completion_plan(&env(&[("SHELL", "/bin/sh")]), home, "linux").is_none());
    assert!(completion_plan(&env(&[("SHELL", "/bin/zsh")]), home, "win32").is_none());
    assert!(completion_plan(&env(&[]), home, "linux").is_none());
}

#[test]
fn rc_file_edits() {
    let dir = TempDir::new("setup-rc");
    let rc = RcLine {
        file: dir.0.join(".zshrc"),
        line: "LINE".into(),
        marker: ".zfunc",
    };
    // No file yet: it is made.
    append_rc_line(&rc).unwrap();
    assert_eq!(
        std::fs::read_to_string(&rc.file).unwrap(),
        "\n# nocal tab completion\nLINE\n"
    );
    // A file with no newline at the end gets one first.
    std::fs::write(&rc.file, "alias x=y").unwrap();
    append_rc_line(&rc).unwrap();
    assert_eq!(
        std::fs::read_to_string(&rc.file).unwrap(),
        "alias x=y\n\n# nocal tab completion\nLINE\n"
    );
    assert!(!rc_has_marker(&rc));
    std::fs::write(&rc.file, "fpath+=(~/.zfunc)\n").unwrap();
    assert!(rc_has_marker(&rc));
    append_rc_line(&rc).unwrap();
    assert_eq!(
        std::fs::read_to_string(&rc.file).unwrap(),
        "fpath+=(~/.zfunc)\n\n# nocal tab completion\nLINE\n"
    );
    // A folder that does not exist: Node's words.
    let missing = RcLine {
        file: dir.0.join("no/.zshrc"),
        ..rc
    };
    let err = append_rc_line(&missing).unwrap_err();
    assert!(
        err.starts_with("ENOENT: no such file or directory, open '"),
        "{err}"
    );
}

#[test]
fn skill_states() {
    let home = TempDir::new("setup-skill");
    let dir = skill_dir(&env(&[]), home.0.as_path());
    assert_eq!(dir, home.0.as_path().join(".claude/skills/nocal"));
    assert_eq!(
        skill_dir(&env(&[("CLAUDE_CONFIG_DIR", "/c")]), home.0.as_path()),
        PathBuf::from("/c/skills/nocal")
    );

    assert_eq!(skill_state(&dir), SkillState::NoClaude);
    std::fs::create_dir(home.0.as_path().join(".claude")).unwrap();
    assert_eq!(skill_state(&dir), SkillState::Missing);

    install_skill(&dir).unwrap();
    assert_eq!(skill_state(&dir), SkillState::Current);
    let record = std::fs::read_to_string(dir.join(SKILL_RECORD)).unwrap();
    assert!(record.starts_with("{\"files\":{\"SKILL.md\":\""));
    assert!(record.ends_with("\"}}\n"));

    // An edit by the person.
    std::fs::write(dir.join("SKILL.md"), "mine").unwrap();
    assert_eq!(skill_state(&dir), SkillState::Modified);

    // An older skill that setup wrote: the record matches the files.
    let old = "old skill\n";
    std::fs::write(dir.join("SKILL.md"), old).unwrap();
    std::fs::write(
        dir.join(SKILL_RECORD),
        format!("{{\"files\":{{\"SKILL.md\":\"{}\"}}}}\n", sha256(old)),
    )
    .unwrap();
    assert_eq!(skill_state(&dir), SkillState::Old);

    // A record that names a file outside the folder is not trusted.
    std::fs::write(
        dir.join(SKILL_RECORD),
        format!(
            "{{\"files\":{{\"SKILL.md\":\"{}\",\"../x\":\"y\"}}}}",
            sha256(old)
        ),
    )
    .unwrap();
    assert_eq!(skill_state(&dir), SkillState::Modified);
    // An empty record is not trusted either.
    std::fs::write(dir.join(SKILL_RECORD), "{\"files\":{}}").unwrap();
    assert_eq!(skill_state(&dir), SkillState::Modified);

    // The old record: one hash over every file.
    std::fs::write(
        dir.join(SKILL_RECORD),
        format!("{{\"sha256\":\"{}\"}}", joined_hash(&dir)),
    )
    .unwrap();
    assert_eq!(skill_state(&dir), SkillState::Old);
    std::fs::write(dir.join("reference.md"), "edited").unwrap();
    assert_eq!(skill_state(&dir), SkillState::Modified);

    // A link is left alone.
    #[cfg(unix)]
    {
        std::fs::remove_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(home.0.as_path(), &dir).unwrap();
        assert_eq!(skill_state(&dir), SkillState::Link);
    }
}

#[test]
fn skill_files_are_the_repo_skill() {
    let names: Vec<&str> = SKILL_FILES.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["SKILL.md", "reference.md", "generated.md"]);
    assert!(SKILL_FILES[0].1.starts_with("---\n"));
    // Every build, the Windows one too, embeds the files with LF endings.
    assert!(SKILL_FILES.iter().all(|(_, text)| !text.contains('\r')));
}

#[test]
fn tildes() {
    let home = Path::new("/home/me");
    assert_eq!(tilde(Path::new("/home/me"), home), "~");
    assert_eq!(tilde(Path::new("/home/me/.zshrc"), home), "~/.zshrc");
    assert_eq!(tilde(Path::new("/home/meme/x"), home), "/home/meme/x");
    assert_eq!(tilde(Path::new("/etc/x"), home), "/etc/x");
}

#[test]
fn browsers() {
    assert!(browser_likely(&env(&[]), "darwin"));
    assert!(!browser_likely(&env(&[("SSH_TTY", "/dev/x")]), "darwin"));
    assert!(browser_likely(&env(&[("SSH_TTY", "")]), "darwin"));
    assert!(!browser_likely(&env(&[]), "linux"));
    assert!(browser_likely(&env(&[("DISPLAY", ":0")]), "linux"));
    assert!(browser_likely(&env(&[("WAYLAND_DISPLAY", "w")]), "linux"));
}

#[test]
fn names_of_harnesses() {
    assert_eq!(
        harness_names(&Harness::ALL, "or"),
        "Claude Code, Codex or Gemini CLI"
    );
    assert_eq!(harness_names(&Harness::ALL[..1], "and"), "Claude Code");
    assert_eq!(
        harness_names(&Harness::ALL[..2], "and"),
        "Claude Code and Codex"
    );
    assert_eq!(harness_names(&[], "and"), "");
}

#[test]
fn answers() {
    assert_eq!(answer("", Answer::Yes), Answer::Yes);
    assert_eq!(answer("", Answer::Skip), Answer::Skip);
    assert_eq!(answer("YES", Answer::Skip), Answer::Yes);
    assert_eq!(answer("No", Answer::Yes), Answer::Skip);
    assert_eq!(answer("maybe", Answer::Yes), Answer::Again);
}

#[test]
fn prompts() {
    assert_eq!(ask_prompt(&Pen::PLAIN, "L", "h"), "\nL\nh\n› ");
    assert_eq!(ask_prompt(&Pen::PLAIN, "", ""), "› ");
}

#[test]
fn rc_line_never_runs_part_of_the_path() {
    assert_eq!(shell_path("/h/x/nocal", "/h"), "\"$HOME/x/nocal\"");
    assert_eq!(shell_path("/data/nocal", "/h"), "\"/data/nocal\"");
    assert_eq!(shell_path("/data/it's/nocal", "/h"), "\"/data/it's/nocal\"");
    for bad in ["\"", "$", "`", "\\", "\n", "\t", "\u{7f}"] {
        assert_eq!(
            shell_path(&format!("/h/a{bad}b"), "/h"),
            format!("'/h/a{bad}b'")
        );
    }
    assert_eq!(shell_path("/h/a$b'c", "/h"), "'/h/a$b'\\''c'");

    let dir = TempDir::new("setup-rc-quote");
    let marker = dir.0.join("ran");
    let data = format!(
        "{}/x\"$(touch {m})\"`touch {m}`'q'\\",
        dir.0.display(),
        m = marker.display()
    );
    let plan = completion_plan(
        &env(&[("SHELL", "/bin/bash"), ("XDG_DATA_HOME", &data)]),
        Path::new("/h"),
        "linux",
    )
    .unwrap();
    let line = plan.rc.unwrap().line;
    assert!(line.starts_with("source '"), "{line}");
    #[cfg(unix)]
    {
        // bash reads the word as the path itself and runs nothing.
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!("source() {{ printf %s \"$1\"; }}; {line}"))
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{data}/bash-completion/completions/nocal")
        );
        assert!(!marker.exists());
    }

    // The zsh line is fixed text, and fish needs no rc line.
    let zsh = completion_plan(
        &env(&[("SHELL", "zsh"), ("ZDOTDIR", "/z\"$(id)")]),
        Path::new("/h\"$(id)"),
        "linux",
    )
    .unwrap();
    assert_eq!(
        zsh.rc.unwrap().line,
        "fpath+=(\"$HOME/.zfunc\"); autoload -Uz compinit && compinit"
    );
    let fish = completion_plan(
        &env(&[("SHELL", "fish"), ("XDG_CONFIG_HOME", "/c$(id)")]),
        Path::new("/h"),
        "linux",
    )
    .unwrap();
    assert!(fish.rc.is_none());
}

// ------------------------------------------------------------ the desktop app

use crate::desktop_app::{AppOs, AppResult, InstalledApp};

/// A person who gives these answers in order, and the lines shown.
struct FakeAsk {
    answers: Vec<Option<String>>,
    asked: Vec<String>,
    told: Vec<String>,
}

impl FakeAsk {
    fn new(answers: &[Option<&str>]) -> FakeAsk {
        FakeAsk {
            answers: answers
                .iter()
                .rev()
                .map(|a| a.map(str::to_string))
                .collect(),
            asked: Vec::new(),
            told: Vec::new(),
        }
    }
}

impl Ask for FakeAsk {
    fn ask(&mut self, label: &str, _hint: &str) -> Option<String> {
        self.asked.push(label.to_string());
        self.answers.pop().flatten()
    }

    fn tell(&mut self, text: &str) {
        self.told.push(text.to_string());
    }
}

fn installed_result() -> AppResult {
    AppResult {
        version: "4.6.1".into(),
        was: None,
        installed: true,
        path: Some(PathBuf::from("/Applications/nocal.app")),
        os: AppOs::Mac,
        signer: Some("team".into()),
    }
}

/// Runs the step with an installer that counts its runs.
fn app_run(plan: &AppPlan, answers: &[Option<&str>], ok: bool) -> (FakeAsk, usize, bool) {
    let mut person = FakeAsk::new(answers);
    let mut more = true;
    let mut runs = 0;
    app_step(&mut person, &Pen::PLAIN, plan, &mut more, &mut |say| {
        runs += 1;
        say("Downloading nocal 4.6.1 (141 MB)...");
        if ok {
            Ok(installed_result())
        } else {
            Err(crate::desktop_app::install_failed(
                "The download does not match.",
            ))
        }
    });
    (person, runs, more)
}

#[test]
fn app_question_accepted() {
    // Enter means yes.
    let (person, runs, more) = app_run(&AppPlan::Offer, &[Some("")], true);
    assert_eq!(runs, 1);
    assert!(more);
    assert_eq!(person.asked, vec!["Get the nocal desktop app?"]);
    assert_eq!(
        person.told,
        vec![
            "Downloading nocal 4.6.1 (141 MB)...",
            "Installed the nocal app 4.6.1 (/Applications/nocal.app).",
        ]
    );
    // A failed install says why and how to try again; setup goes on.
    let (person, runs, more) = app_run(&AppPlan::Offer, &[Some("y")], false);
    assert_eq!(runs, 1);
    assert!(more);
    assert_eq!(
        person.told[1..],
        [
            "The download does not match.".to_string(),
            "Try again later with: nocal app install".to_string(),
        ]
    );
}

#[test]
fn app_question_declined() {
    let (person, runs, more) = app_run(&AppPlan::Offer, &[Some("n")], true);
    assert_eq!(runs, 0, "nothing installed");
    assert!(more);
    assert_eq!(person.told, vec!["Get it later with: nocal app install"]);
    // Input ended (Ctrl-D): stop asking.
    let (_, runs, more) = app_run(&AppPlan::Offer, &[None], true);
    assert_eq!(runs, 0);
    assert!(!more);
}

#[test]
fn app_already_installed() {
    let (person, runs, _) = app_run(&AppPlan::Installed(Some("4.6.1".into())), &[], true);
    assert_eq!(runs, 0);
    assert!(person.asked.is_empty(), "no question");
    assert_eq!(
        person.told,
        vec!["The nocal desktop app 4.6.1 is installed."]
    );
    let (person, _, _) = app_run(&AppPlan::Installed(None), &[], true);
    assert_eq!(person.told, vec!["The nocal desktop app is installed."]);
    let plan = app_plan("darwin", || {
        Some(InstalledApp {
            path: None,
            version: Some("5.0.0".into()),
        })
    });
    assert_eq!(plan, AppPlan::Installed(Some("5.0.0".into())));
    assert_eq!(app_command(&plan), None);
}

#[test]
fn app_skipped_on_linux() {
    let plan = app_plan("linux", || panic!("Linux never looks"));
    assert_eq!(plan, AppPlan::Skip);
    let (person, runs, more) = app_run(&plan, &[], true);
    assert_eq!(runs, 0);
    assert!(more);
    assert!(person.asked.is_empty() && person.told.is_empty(), "quiet");
    assert_eq!(app_command(&plan), None);
}

#[test]
fn app_command_without_a_terminal() {
    for platform in ["darwin", "win32"] {
        let plan = app_plan(platform, || None);
        assert_eq!(plan, AppPlan::Offer);
        assert_eq!(app_command(&plan), Some("nocal app install --yes"));
    }
}
