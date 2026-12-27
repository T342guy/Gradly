//! The Android SDK, and opening an app on a phone or emulator.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::gradle::on_path;

/// Where the SDK is, and whether Gradle can find it by itself.
#[derive(Debug, PartialEq, Eq)]
pub struct Sdk {
    pub dir: PathBuf,
    /// Neither the environment nor local.properties names it.
    pub needs_env: bool,
}

pub fn sdk(root: &Path) -> Option<Sdk> {
    let known = |dir: PathBuf| Sdk {
        dir,
        needs_env: false,
    };
    // The order the Android plugin looks in.
    if let Some(dir) = local_properties(root) {
        return Some(known(dir));
    }
    for name in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(dir) = std::env::var_os(name).filter(|v| !v.is_empty()) {
            return Some(known(dir.into()));
        }
    }
    let home = std::env::home_dir()?;
    let usual = if cfg!(target_os = "macos") {
        home.join("Library/Android/sdk")
    } else if cfg!(windows) {
        home.join("AppData/Local/Android/Sdk")
    } else {
        home.join("Android/Sdk")
    };
    usual.is_dir().then_some(Sdk {
        dir: usual,
        needs_env: true,
    })
}

fn local_properties(root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(root.join("local.properties")).ok()?;
    let dir = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("sdk.dir"))?
        .trim_start()
        .strip_prefix(['=', ':'])?
        .trim();
    // `C\:\\Users\\me` in a properties file is `C:\Users\me`.
    let mut path = String::new();
    let mut chars = dir.chars();
    while let Some(c) = chars.next() {
        path.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(path.into())
}

pub fn adb(root: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "adb.exe" } else { "adb" };
    sdk(root)
        .map(|sdk| sdk.dir.join("platform-tools").join(name))
        .filter(|path| path.is_file())
        .or_else(|| on_path("adb"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    /// `device` when it is ready.
    pub state: String,
    pub model: Option<String>,
}

impl Device {
    pub fn describe(&self) -> String {
        match &self.model {
            Some(model) => format!("{} ({model})", self.serial),
            None => self.serial.clone(),
        }
    }
}

pub fn devices(adb: &Path) -> Result<Vec<Device>> {
    Ok(read_devices(&run(adb, &["devices", "-l"])?))
}

fn read_devices(text: &str) -> Vec<Device> {
    text.lines()
        .skip_while(|line| !line.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some(Device {
                serial: words.next()?.to_owned(),
                state: words.next()?.to_owned(),
                model: words
                    .find_map(|w| w.strip_prefix("model:"))
                    .map(|model| model.replace('_', " ")),
            })
        })
        .collect()
}

/// The device to use. Never chooses between several.
pub fn choose(devices: Vec<Device>, wanted: Option<&str>) -> Result<Device> {
    if let Some(serial) = wanted {
        return match devices.into_iter().find(|d| d.serial == serial) {
            Some(device) => ready(device),
            None => Err(Error::new(format!("there is no device `{serial}`"))
                .help("`adb devices` lists them")),
        };
    }
    let mut usable: Vec<_> = devices.iter().filter(|d| d.state == "device").collect();
    match (usable.len(), devices.len()) {
        (1, _) => Ok(usable.remove(0).clone()),
        (0, 0) => Err(Error::new("no phone or emulator is connected")
            .help("connect a phone with USB debugging on, or start an emulator")),
        (0, _) => ready(devices.into_iter().next().expect("there is one")),
        _ => {
            let names: Vec<_> = usable.iter().map(|d| d.describe()).collect();
            Err(Error::new("several devices are connected")
                .help(format!("choose one with --device: {}", names.join(", "))))
        }
    }
}

fn ready(device: Device) -> Result<Device> {
    let name = device.describe();
    match device.state.as_str() {
        "device" => Ok(device),
        "unauthorized" => Err(
            Error::new(format!("{name} does not trust this computer yet"))
                .help("unlock it and allow USB debugging"),
        ),
        state => Err(Error::new(format!("{name} is not ready: it is {state}"))),
    }
}

/// Opens an app that is installed. False if it has no screen to open.
pub fn open(adb: &Path, device: &Device, app_id: &str) -> Result<bool> {
    let shell = ["-s", &device.serial, "shell"];
    let found = run(
        adb,
        &[
            &shell[..],
            &["cmd", "package", "resolve-activity", "--brief"],
            &["-a", "android.intent.action.MAIN"],
            &["-c", "android.intent.category.LAUNCHER", app_id],
        ]
        .concat(),
    )?;
    let Some(activity) = launcher(&found, app_id) else {
        return Ok(false);
    };
    // The phone's shell reads this, and `$` is usual in class names.
    let quoted = format!("'{activity}'");
    let said = run(adb, &[&shell[..], &["am", "start", "-n", &quoted]].concat())?;
    match said.lines().find(|line| line.starts_with("Error")) {
        Some(error) => Err(Error::new(format!("could not open {app_id}: {error}"))),
        None => Ok(true),
    }
}

fn launcher<'a>(text: &'a str, app_id: &str) -> Option<&'a str> {
    let line = text.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    line.strip_prefix(app_id)?.starts_with('/').then_some(line)
}

fn run(adb: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new(adb)
        .args(args)
        .output()
        .map_err(|e| Error::new(format!("could not start {}: {e}", adb.display())))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(Error::new(format!("adb failed: {}", why.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A built app, as the Android plugin describes it.
#[derive(Debug, PartialEq, Eq)]
pub struct Apk {
    pub app_id: String,
    pub files: Vec<PathBuf>,
}

impl Apk {
    /// `variant` is written as in task names: `Debug`, `FreeRelease`.
    pub fn read(build_dir: &Path, variant: &str) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Metadata {
            application_id: String,
            elements: Vec<Element>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Element {
            output_file: String,
        }
        let dir = apk_dir(&build_dir.join("outputs/apk"), variant)?;
        let json = std::fs::read(dir.join("output-metadata.json")).ok()?;
        let metadata: Metadata = serde_json::from_slice(&json).ok()?;
        Some(Self {
            app_id: metadata.application_id,
            files: metadata
                .elements
                .iter()
                .map(|e| dir.join(&e.output_file))
                .collect(),
        })
    }
}

/// `debug` for `Debug`, and `free/debug` for `FreeDebug`.
fn apk_dir(base: &Path, variant: &str) -> Option<PathBuf> {
    let folders = |dir: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.path()).filter(|p| p.is_dir()).collect()
    };
    let variant = variant.to_lowercase();
    let top = folders(base);
    let below: Vec<PathBuf> = top.iter().flat_map(|dir| folders(dir)).collect();
    top.into_iter().chain(below).find(|dir| {
        let name: String = dir
            .strip_prefix(base)
            .into_iter()
            .flatten()
            .map(|part| part.to_string_lossy().to_lowercase())
            .collect();
        name == variant && dir.join("output-metadata.json").is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = "* daemon started successfully\nList of devices attached\n\
        2A021FDH300ABC         device usb:1-2 product:oriole model:Pixel_6 device:oriole\n\
        emulator-5554          offline transport_id:2\n\n";

    #[test]
    fn reads_devices() {
        let devices = read_devices(DEVICES);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].describe(), "2A021FDH300ABC (Pixel 6)");
        assert_eq!(devices[1].state, "offline");
        assert_eq!(read_devices("List of devices attached\n\n"), []);
    }

    #[test]
    fn uses_the_only_ready_device() {
        let devices = read_devices(DEVICES);
        let chosen = choose(devices.clone(), None).unwrap();
        assert_eq!(chosen.serial, "2A021FDH300ABC");
        assert!(choose(devices.clone(), Some("emulator-5554")).is_err());
        assert!(choose(devices, Some("other")).is_err());
        assert!(choose(vec![], None).is_err());
    }

    #[test]
    fn does_not_choose_between_devices() {
        let two = read_devices("List of devices attached\na device\nb device\n");
        let error = choose(two.clone(), None).unwrap_err();
        assert_eq!(error.help, ["choose one with --device: a, b"]);
        assert_eq!(choose(two, Some("b")).unwrap().serial, "b");
    }

    #[test]
    fn finds_the_screen_to_open() {
        let text = "priority=0 preferredOrder=0\norg.quitlock.dev/org.quitlock.MainActivity\n";
        assert_eq!(
            launcher(text, "org.quitlock.dev"),
            Some("org.quitlock.dev/org.quitlock.MainActivity")
        );
        assert_eq!(launcher("No activity found\n", "org.quitlock.dev"), None);
        // Android answers with its own chooser if there are several.
        assert_eq!(
            launcher("android/com.android.Resolver\n", "org.quitlock.dev"),
            None
        );
    }

    #[test]
    fn reads_the_sdk_from_local_properties() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("local.properties");
        std::fs::write(&file, "# x\nsdk.dir=/opt/sdk\n").unwrap();
        assert_eq!(local_properties(dir.path()), Some("/opt/sdk".into()));
        std::fs::write(&file, "sdk.dir = C\\:\\\\Users\\\\me\n").unwrap();
        assert_eq!(local_properties(dir.path()), Some(r"C:\Users\me".into()));
    }

    #[test]
    fn reads_what_was_built() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("outputs/apk/debug");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(
            out.join("output-metadata.json"),
            r#"{"version":3,"applicationId":"org.quitlock.dev","variantName":"debug",
                "elements":[{"type":"SINGLE","outputFile":"app-debug.apk"}]}"#,
        )
        .unwrap();
        let apk = Apk::read(dir.path(), "Debug").unwrap();
        assert_eq!(apk.app_id, "org.quitlock.dev");
        assert_eq!(apk.files, [out.join("app-debug.apk")]);
        assert_eq!(Apk::read(dir.path(), "Release"), None);

        let flavored = dir.path().join("outputs/apk/freeStore/debug");
        std::fs::create_dir_all(&flavored).unwrap();
        std::fs::write(
            flavored.join("output-metadata.json"),
            r#"{"applicationId":"org.quitlock.free","elements":[]}"#,
        )
        .unwrap();
        let apk = Apk::read(dir.path(), "FreeStoreDebug").unwrap();
        assert_eq!(apk.app_id, "org.quitlock.free");
        assert_eq!(Apk::read(dir.path(), "Debug").unwrap().files.len(), 1);
    }
}
