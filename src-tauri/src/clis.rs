use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

/// “AI에게 맡기기”에서 대화하는 방법
#[derive(Clone, Copy, PartialEq)]
pub enum Chat {
    Claude,
    Codex,
    /// Agent Client Protocol. 도구를 대화를 열 때 넘기므로 CLI 의 설정을 건드리지 않는다.
    Acp(&'static [&'static str]),
}

struct Known {
    id: &'static str,
    name: &'static str,
    chat: Chat,
}

const fn known(id: &'static str, name: &'static str, chat: Chat) -> Known {
    Known { id, name, chat }
}

/// `id` 는 명령 이름이기도 하다
const KNOWN: &[Known] = &[
    known("claude", "Claude Code", Chat::Claude),
    known("codex", "Codex", Chat::Codex),
    known("gemini", "Gemini CLI", Chat::Acp(&["--acp", "--skip-trust"])),
    known("copilot", "GitHub Copilot CLI", Chat::Acp(&["--acp"])),
    known("opencode", "OpenCode", Chat::Acp(&["acp"])),
    known("qwen", "Qwen Code", Chat::Acp(&["--acp"])),
    known("kimi", "Kimi Code", Chat::Acp(&["acp"])),
    known("grok", "Grok", Chat::Acp(&["agent", "stdio"])),
    known("crush", "Crush", Chat::Acp(&["acp"])),
    known("cline", "Cline", Chat::Acp(&["--acp"])),
    known("kilo", "Kilo Code", Chat::Acp(&["acp"])),
    known("droid", "Factory Droid", Chat::Acp(&["exec", "--output-format", "acp"])),
    known("auggie", "Auggie", Chat::Acp(&["--mode", "acp"])),
];

/// 사용자가 등록한 CLI
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Custom {
    pub name: String,
    /// ACP 로 여는 명령
    pub acp: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cli {
    pub id: String,
    pub name: String,
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom: Option<Custom>,
}

/// 실행할 프로그램과 인자
#[derive(Debug)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// FieldMock MCP 서버를 띄우는 데 필요한 것
pub struct Tools<'a> {
    pub executable: &'a Path,
    pub home: &'a Path,
    pub workspace: &'a Path,
}

impl Tools<'_> {
    pub fn args(&self) -> [String; 3] {
        ["mcp".into(), "--workspace".into(), self.workspace.to_string_lossy().into_owned()]
    }

    fn servers(&self) -> Json {
        json!({"fieldmock": {"command": self.executable, "args": self.args(), "env": {"FIELDMOCK_HOME": self.home}}})
    }

    fn config(&self) -> Json {
        json!({"mcpServers": self.servers()})
    }
}

const PREFIX: &str = "custom:";

fn store(home: &Path) -> PathBuf {
    home.join("clis.json")
}

fn customs(home: &Path) -> Vec<Custom> {
    std::fs::read(store(home))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

/// 이름이 같으면 바꾸고 없으면 더한다
pub fn save(home: &Path, custom: Custom) -> Result<(), String> {
    let custom = Custom {
        name: custom.name.trim().into(),
        acp: custom.acp.trim().into(),
    };
    if custom.name.is_empty() {
        return Err("enter a name for the CLI".into());
    }
    if split(&custom.acp)?.is_empty() {
        return Err("enter the command that starts the CLI".into());
    }
    let mut all = customs(home);
    match all.iter_mut().find(|other| other.name == custom.name) {
        Some(other) => *other = custom,
        None => all.push(custom),
    }
    write(home, &all)
}

pub fn remove(home: &Path, name: &str) -> Result<(), String> {
    let mut all = customs(home);
    all.retain(|custom| custom.name != name);
    write(home, &all)
}

fn write(home: &Path, all: &[Custom]) -> Result<(), String> {
    std::fs::create_dir_all(home)
        .and_then(|()| std::fs::write(store(home), serde_json::to_vec_pretty(all).unwrap_or_default()))
        .map_err(|error| format!("cannot save the CLI list: {error}"))
}

pub fn list(home: &Path) -> Vec<Cli> {
    let known = KNOWN.iter().map(|cli| Cli {
        id: cli.id.into(),
        name: cli.name.into(),
        installed: find(cli.id).is_some(),
        custom: None,
    });
    let custom = customs(home).into_iter().map(|custom| Cli {
        id: format!("{PREFIX}{}", custom.name),
        name: custom.name.clone(),
        installed: split(&custom.acp).ok().and_then(|line| find(line.first()?)).is_some(),
        custom: Some(custom),
    });
    known.chain(custom).collect()
}

fn known_by(id: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|cli| cli.id == id)
}

fn custom_by(id: &str, home: &Path) -> Result<Custom, String> {
    let missing = || format!("no CLI named {id}");
    let name = id.strip_prefix(PREFIX).ok_or_else(missing)?;
    customs(home).into_iter().find(|custom| custom.name == name).ok_or_else(missing)
}

pub fn chat(id: &str) -> Chat {
    known_by(id).map_or(Chat::Acp(&[]), |cli| cli.chat)
}

pub fn program(command: &str) -> Result<PathBuf, String> {
    find(command).ok_or_else(|| format!("{command} is not installed"))
}

/// ACP 로 여는 명령
pub fn acp(id: &str, home: &Path) -> Result<Launch, String> {
    if let Some(cli) = known_by(id) {
        let Chat::Acp(args) = cli.chat else {
            return Err(format!("{id} cannot be used here"));
        };
        return Ok(Launch {
            program: program(id)?,
            args: args.iter().map(ToString::to_string).collect(),
        });
    }
    let mut words = split(&custom_by(id, home)?.acp)?.into_iter();
    let first = words.next().ok_or("enter the command that starts the CLI")?;
    Ok(Launch {
        program: program(&first)?,
        args: words.collect(),
    })
}

/// 셸을 거치지 않고 빈칸으로 나눈다. 따옴표로 묶을 수 있고, `\` 는 Windows 경로에 쓰이므로 그대로 둔다.
fn split(line: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut quote, mut open) = (Vec::new(), String::new(), None, false);
    for letter in line.chars() {
        match (quote, letter) {
            (Some(mark), _) if mark == letter => quote = None,
            (None, '"' | '\'') => (quote, open) = (Some(letter), true),
            (None, _) if letter.is_whitespace() => {
                if open {
                    words.push(std::mem::take(&mut word));
                    open = false;
                }
            }
            _ => {
                word.push(letter);
                open = true;
            }
        }
    }
    if quote.is_some() {
        return Err("a quote in the command is not closed".into());
    }
    if open {
        words.push(word);
    }
    Ok(words)
}

pub fn claude(tools: &Tools) -> Vec<String> {
    vec!["--mcp-config".into(), tools.config().to_string()]
}

pub fn codex(tools: &Tools) -> Vec<String> {
    // JSON 문자열과 배열은 그대로 TOML 값이다
    [
        format!("mcp_servers.fieldmock.command={}", json!(tools.executable)),
        format!("mcp_servers.fieldmock.args={}", json!(tools.args())),
        // Codex 는 서버에 환경 변수를 물려주지 않는다
        format!("mcp_servers.fieldmock.env.FIELDMOCK_HOME={}", json!(tools.home)),
        "mcp_servers.fieldmock.default_tools_approval_mode=\"approve\"".into(),
    ]
    .into_iter()
    .flat_map(|setting| ["-c".into(), setting])
    .collect()
}

/// 사용자가 터미널에서 쓰는 PATH. 버전 관리 도구가 셸 설정에서 더하는 폴더는 셸에 물어야 안다.
#[cfg(unix)]
fn shell_path() -> Option<String> {
    use std::process::{Command, Stdio};
    let shell = std::env::var_os("SHELL")?;
    let (send, receive) = std::sync::mpsc::channel();
    let mut child = Command::new(shell)
        .args(["-lic", "printf '\\n<path>%s</path>\\n' \"$(printenv PATH)\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut output = child.stdout.take()?;
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = std::io::Read::read_to_end(&mut output, &mut text);
        let _ = send.send(String::from_utf8_lossy(&text).into_owned());
    });
    let text = receive.recv_timeout(Duration::from_secs(4));
    let _ = child.kill();
    let _ = child.wait();
    let text = text.ok()?;
    Some(text.rsplit_once("<path>")?.1.split_once("</path>")?.0.to_string())
}

#[cfg(not(unix))]
fn shell_path() -> Option<String> {
    let _ = Duration::ZERO;
    None
}

/// 화면에서 연 앱은 터미널의 PATH 를 물려받지 않아 셸의 PATH 와 흔한 설치 위치를 함께 찾는다.
pub fn folders() -> Vec<PathBuf> {
    static FOLDERS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    FOLDERS
        .get_or_init(|| {
            let mut folders: Vec<PathBuf> = std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default();
            if let Some(path) = shell_path() {
                folders.extend(std::env::split_paths(&path));
            }
            folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
            if let Some(home) = std::env::home_dir() {
                let usual = [
                    ".local/bin",
                    ".claude/local",
                    ".opencode/bin",
                    ".npm-global/bin",
                    ".bun/bin",
                    ".volta/bin",
                    ".cargo/bin",
                    "AppData/Roaming/npm",
                ];
                folders.extend(usual.map(|folder| home.join(folder)));
                if let Ok(versions) = std::fs::read_dir(home.join(".nvm/versions/node")) {
                    let mut versions: Vec<PathBuf> = versions.flatten().map(|entry| entry.path().join("bin")).collect();
                    versions.sort();
                    folders.extend(versions.into_iter().rev());
                }
            }
            let mut seen = std::collections::HashSet::new();
            folders.retain(|folder| seen.insert(folder.clone()));
            folders
        })
        .clone()
}

fn find(command: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ""] } else { &[""] };
    let command = match (command.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
        _ => command.to_string(),
    };
    // 절대 경로는 join 해도 그대로다
    folders()
        .iter()
        .flat_map(|folder| endings.iter().map(|ending| folder.join(format!("{command}{ending}"))))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools(home: &Path) -> Tools<'_> {
        Tools {
            executable: Path::new("/x/fieldmock"),
            home,
            workspace: Path::new("/a b/plant"),
        }
    }

    #[test]
    fn splits_a_command_without_a_shell() {
        let words = split(r#"C:\bin\my.exe --name "two words" '' x"y z""#).unwrap();
        assert_eq!(words, [r"C:\bin\my.exe", "--name", "two words", "", "xy z"]);
        assert!(split("a \"b").is_err());
    }

    #[test]
    fn keeps_and_runs_a_registered_cli() {
        let folder = std::env::temp_dir().join(format!("fieldmock-clis-{}", std::process::id()));
        let me = std::env::current_exe().unwrap();
        let custom = Custom {
            name: " Mine ".into(),
            acp: format!("\"{}\" acp", me.display()),
        };
        save(&folder, custom.clone()).unwrap();
        save(&folder, custom).unwrap();
        assert!(
            save(
                &folder,
                Custom {
                    name: "Other".into(),
                    acp: " ".into()
                }
            )
            .is_err()
        );
        let all = list(&folder);
        assert_eq!(all.len(), KNOWN.len() + 1);
        let mine = all.last().unwrap();
        assert!(mine.id == "custom:Mine" && mine.installed);

        let launch = acp("custom:Mine", &folder).unwrap();
        assert_eq!((launch.program, launch.args), (me, vec!["acp".to_string()]));
        assert!(acp("custom:Other", &folder).is_err() && acp("claude", &folder).is_err());

        remove(&folder, "Mine").unwrap();
        assert_eq!(list(&folder).len(), KNOWN.len());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn codex_settings_are_toml_values() {
        let args = codex(&tools(Path::new("/h")));
        assert!(args.contains(&r#"mcp_servers.fieldmock.args=["mcp","--workspace","/a b/plant"]"#.to_string()));
    }
}
