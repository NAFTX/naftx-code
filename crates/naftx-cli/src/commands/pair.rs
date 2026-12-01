//! `naftx pair`: QR-code pairing and device revocation.

use std::path::Path;

use anyhow::Result;
use clap::Subcommand;
use naftx_protocol::client::{Client, ensure_daemon};
use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Public https address of your own tunnel to the daemon (Tailscale,
    /// Cloudflare Tunnel, ...)
    #[arg(long)]
    url: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// List paired devices.
    List,
    /// Revoke a device's access immediately.
    Revoke { device_id: String },
}

/// The code travels in the fragment, which browsers never send to a server.
fn pairing_link(base: &str, code: &str) -> String {
    format!("{}/#pair={code}", base.trim_end_matches('/'))
}

/// Light modules on the terminal's dark background, as scanners expect.
fn render_qr(text: &str) -> Result<String> {
    Ok(QrCode::new(text)?
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .build())
}

pub fn run(home: &Path, args: Args) -> Result<()> {
    let client = ensure_daemon(home)?;
    match args.action {
        Some(Action::List) => {
            for device in client.devices()? {
                println!("{}  {}", device.id, device.name);
            }
        }
        Some(Action::Revoke { device_id }) => {
            client.revoke_device(&device_id)?;
            println!("Revoked {device_id}");
        }
        None => {
            let base = match &args.url {
                // Refuses a cleartext public address before a code is issued.
                Some(url) => Client::new(url, "")?.base_url().to_owned(),
                None => client.base_url().to_owned(),
            };
            let code = client.start_pairing()?;
            let link = pairing_link(&base, &code.code);
            println!("{}", render_qr(&link)?);
            println!("{link}");
            println!("Single use. Expires in 5 minutes.");
            if args.url.is_none() {
                println!(
                    "This address works only on this machine or through a port forward.\n\
                     For a phone, start your tunnel and run `naftx pair --url https://...`."
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_fragment_link_and_a_qr_code() {
        let link = pairing_link("https://box.example/", "abc");
        assert_eq!(link, "https://box.example/#pair=abc");
        assert!(render_qr(&link).unwrap().lines().count() > 10);
    }
}
