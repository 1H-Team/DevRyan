//! The command line: which edge to start and which server behind it.
//!
//! `devryan-app [--edge PATH] [--server-directory PATH] [-- PROGRAM ARGUMENTS...]`
//!
//! The packaged app will name its own (E3). Without them the app still opens,
//! on its recovery screen, and says what is missing.

use devryan_app_backend::Config;

use crate::link;

#[derive(Debug, Default)]
pub struct Options {
    pub backend: Option<Config>,
    /// The test driver's socket and a window that never takes focus (feature `driver` only).
    #[cfg(feature = "driver")]
    pub inspect: Option<String>,
}

impl Options {
    pub fn read(arguments: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut arguments = arguments.into_iter();
        let (mut edge, mut directory, mut server) = (None, None, None);
        #[cfg(feature = "driver")]
        let mut inspect = None;
        while let Some(argument) = arguments.next() {
            let mut value = || arguments.next().ok_or_else(|| format!("{argument} takes a path"));
            match argument.as_str() {
                "--edge" => edge = Some(value()?),
                "--server-directory" => directory = Some(value()?),
                #[cfg(feature = "driver")]
                "--inspect-socket" => inspect = Some(value()?),
                "--" => {
                    let program = arguments.next().ok_or("-- takes the server's program")?;
                    server = Some((program, arguments.by_ref().collect()));
                }
                // Finder starts an app with a process serial number on older systems; it means nothing here.
                other if other.starts_with("-psn_") => {}
                // Rune hands these to the app that runs.
                other if link::ours(other) => {}
                other => return Err(format!("unknown option {other}")),
            }
        }
        let backend = match (edge, server) {
            (Some(edge), Some((program, arguments))) => Some(Config {
                edge: edge.into(),
                program,
                arguments,
                directory: directory.map(Into::into),
                environment: vec![],
            }),
            (None, None) if directory.is_none() => None,
            _ => return Err("--edge and -- PROGRAM go together".into()),
        };
        Ok(Self {
            backend,
            #[cfg(feature = "driver")]
            inspect,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Options, String> {
        Options::read(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn the_servers_arguments_are_its_own() {
        let backend = read("--edge /e --server-directory /d -- node index.js --edge x").unwrap().backend.unwrap();
        assert_eq!((backend.program.as_str(), backend.arguments.join(" ").as_str()), ("node", "index.js --edge x"));
        assert_eq!((backend.edge, backend.directory), ("/e".into(), Some("/d".into())));
    }

    #[test]
    fn a_start_without_a_server_is_allowed_and_half_of_one_is_not() {
        assert!(read("").unwrap().backend.is_none() && read("-psn_0_1").unwrap().backend.is_none());
        assert!(read("devryan://session/1 openchamber://x").unwrap().backend.is_none());
        for refused in [
            "--edge /e",
            "--edge",
            "-- node",
            "--server-directory /d",
            "--edge /e --",
            "--misspelt",
            "https://x",
        ] {
            assert!(read(refused).is_err(), "{refused}");
        }
    }
}
