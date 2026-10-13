use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub(super) struct Options {
    pub panes: usize,
    pub history: usize,
    pub duration_secs: u64,
    pub scenario: String,
    pub text: String,
    pub output_dir: PathBuf,
    pub continuous: bool,
    pub search: bool,
    pub foreground: bool,
}

impl Options {
    pub fn parse(args: &[OsString]) -> anyhow::Result<Self> {
        let mut options = Self {
            panes: 1,
            history: 10_000,
            duration_secs: 60,
            scenario: "mixed".into(),
            text: "ascii".into(),
            output_dir: PathBuf::new(),
            continuous: true,
            search: false,
            foreground: false,
        };
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let flag = flag
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("probe flag must be UTF-8"))?;
            if flag == "--performance-probe" {
                continue;
            }
            if flag == "--static" {
                options.continuous = false;
                continue;
            }
            if flag == "--search" {
                options.search = true;
                continue;
            }
            if flag == "--foreground" {
                options.foreground = true;
                continue;
            }
            let value = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("missing value for {flag}"))?;
            if flag == "--output-dir" || flag == "--outputdir" {
                options.output_dir = PathBuf::from(value);
                continue;
            }
            let value = value
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("value must be UTF-8"))?;
            match flag {
                "--panes" => options.panes = value.parse()?,
                "--history" => options.history = value.parse()?,
                "--duration" | "--duration-secs" => options.duration_secs = value.parse()?,
                "--scenario" => options.scenario = value.into(),
                "--text" => options.text = value.into(),
                _ => anyhow::bail!("unknown native probe argument {flag}"),
            }
        }
        anyhow::ensure!(matches!(options.panes, 1 | 4), "--panes must be 1 or 4");
        anyhow::ensure!(
            matches!(options.history, 10_000 | 100_000),
            "--history must be 10000 or 100000"
        );
        anyhow::ensure!(options.duration_secs > 0, "--duration must be positive");
        anyhow::ensure!(
            matches!(
                options.scenario.as_str(),
                "mixed" | "wheel" | "select" | "resize" | "scrollbar"
            ),
            "unknown scenario"
        );
        anyhow::ensure!(
            matches!(options.text.as_str(), "ascii" | "ansi" | "cjk"),
            "--text must be ascii, ansi or cjk"
        );
        anyhow::ensure!(
            !options.output_dir.as_os_str().is_empty(),
            "explicit --output-dir is required"
        );
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn native_probe_requires_an_explicit_artifact_directory_and_supported_matrix() {
        assert!(Options::parse(&args(&["--performance-probe"])).is_err());
        for (flag, value) in [
            ("--panes", "2"),
            ("--history", "9999"),
            ("--text", "emoji"),
            ("--scenario", "copy"),
            ("--duration", "0"),
        ] {
            assert!(Options::parse(&args(&["--output-dir", "scratch", flag, value])).is_err());
        }
        assert!(Options::parse(&args(&["--output-dir"])).is_err());
        assert!(Options::parse(&args(&["--output-dir", "scratch", "--wat", "1"])).is_err());
    }

    #[test]
    fn native_probe_accepts_search_static_and_four_pane_cjk_matrix() {
        let options = Options::parse(&args(&[
            "--performance-probe",
            "--output-dir",
            "scratch run",
            "--panes",
            "4",
            "--history",
            "100000",
            "--text",
            "cjk",
            "--scenario",
            "scrollbar",
            "--duration",
            "60",
            "--static",
            "--search",
            "--foreground",
        ]))
        .unwrap();
        assert_eq!(
            (options.panes, options.history, options.duration_secs),
            (4, 100000, 60)
        );
        assert_eq!(options.output_dir, PathBuf::from("scratch run"));
        assert!(options.search);
        assert!(options.foreground);
        assert!(!options.continuous);
    }
}
