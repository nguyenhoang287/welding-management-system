//! Manual smoke CLI against a live WMS server.
//!
//! Consolidates the eight smoke suites into one binary so `--all-targets` links
//! the client/storage dependency tree once instead of nine times.

mod cross_auth;
mod data_control_import;
mod idempotency;
mod parity;
mod qc;
mod qc_import;
mod register;
mod register_write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SmokeCommand {
    Parity,
    Qc,
    QcImport,
    DataControlImport,
    Register,
    RegisterWrite,
    Idempotency,
    CrossAuth,
}

impl SmokeCommand {
    fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.unwrap_or("parity") {
            "parity" | "read" => Ok(Self::Parity),
            "qc" => Ok(Self::Qc),
            "qc-import" => Ok(Self::QcImport),
            "data-control-import" => Ok(Self::DataControlImport),
            "register" => Ok(Self::Register),
            "register-write" => Ok(Self::RegisterWrite),
            "idempotency" => Ok(Self::Idempotency),
            "cross-auth" | "auth" => Ok(Self::CrossAuth),
            other => Err(format!(
                "unknown smoke subcommand '{other}'. Expected one of: parity, qc, qc-import, data-control-import, register, register-write, idempotency, cross-auth"
            )),
        }
    }
}

#[tokio::main]
async fn main() {
    let arg = std::env::args().nth(1);
    if matches!(arg.as_deref(), Some("-h" | "--help" | "help")) {
        println!(
            "Usage: wms-smoke [parity|qc|qc-import|data-control-import|register|register-write|idempotency|cross-auth]"
        );
        return;
    }
    let command = match SmokeCommand::parse(arg.as_deref()) {
        Ok(cmd) => cmd,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    match command {
        SmokeCommand::Parity => parity::run().await,
        SmokeCommand::Qc => qc::run().await,
        SmokeCommand::QcImport => qc_import::run().await,
        SmokeCommand::DataControlImport => data_control_import::run().await,
        SmokeCommand::Register => register::run().await,
        SmokeCommand::RegisterWrite => register_write::run().await,
        SmokeCommand::Idempotency => idempotency::run().await,
        SmokeCommand::CrossAuth => cross_auth::run().await,
    }
}

#[cfg(test)]
mod tests {
    use super::SmokeCommand;

    #[test]
    fn defaults_to_parity_when_no_subcommand_is_given() {
        assert_eq!(SmokeCommand::parse(None), Ok(SmokeCommand::Parity));
    }

    #[test]
    fn parses_every_supported_subcommand() {
        let cases = [
            ("parity", SmokeCommand::Parity),
            ("qc", SmokeCommand::Qc),
            ("qc-import", SmokeCommand::QcImport),
            ("data-control-import", SmokeCommand::DataControlImport),
            ("register", SmokeCommand::Register),
            ("register-write", SmokeCommand::RegisterWrite),
            ("idempotency", SmokeCommand::Idempotency),
            ("cross-auth", SmokeCommand::CrossAuth),
            ("auth", SmokeCommand::CrossAuth),
        ];
        for (input, expected) in cases {
            assert_eq!(SmokeCommand::parse(Some(input)), Ok(expected), "{input}");
        }
        assert!(SmokeCommand::parse(Some("shadow")).is_err());
    }
}
