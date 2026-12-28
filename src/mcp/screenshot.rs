#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::process::Command;

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub struct Capture {
    size: [u32; 2],
}

impl Capture {
    pub fn window(window: &gpui::Window) -> Result<Self> {
        let size = window.viewport_size();
        let scale = window.scale_factor();
        Ok(Self {
            size: [size.width, size.height].map(|v| (f32::from(v) * scale).round() as u32),
        })
    }

    pub(super) fn read(self, files: &super::files::Files, client: u32) -> Result<Value> {
        let output = files.create(".png")?;
        #[cfg(target_os = "linux")]
        if gpui::guess_compositor() == "X11" {
            capture_x11(self.size, &output)?;
        } else {
            // Wayland mediates screenshots through the desktop's consent UI.
            let capture = futures_lite::future::block_on(
                ashpd::desktop::screenshot::Screenshot::request()
                    .interactive(true)
                    .send(),
            )?
            .response()?;
            let path = capture
                .uri()
                .to_file_path()
                .ok()
                .context("Portal returned no local screenshot")?;
            std::fs::copy(path, &output)?;
        }
        #[cfg(target_os = "macos")]
        {
            let script = format!(
                r#"ObjC.import('CoreGraphics'); const wins=ObjC.deepUnwrap($.CGWindowListCopyWindowInfo(1,0)); wins.find(w=>w.kCGWindowOwnerPID=={} && w.kCGWindowLayer==0).kCGWindowNumber"#,
                std::process::id()
            );
            let response = Command::new("osascript")
                .args(["-l", "JavaScript", "-e", &script])
                .output()?;
            let id = std::str::from_utf8(&response.stdout)?
                .trim()
                .parse::<u32>()?;
            ensure!(
                Command::new("screencapture")
                    .args(["-x", "-o", "-l", &id.to_string()])
                    .arg(&output)
                    .status()?
                    .success(),
                "Allow screen recording to capture the editor"
            );
        }
        #[cfg(target_os = "windows")]
        {
            let script = r#"Add-Type -AssemblyName System.Drawing
Add-Type 'using System; using System.Runtime.InteropServices; public class Capture { [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr target, uint flags); }'
$handle = (Get-Process -Id $env:EDITOR_PID).MainWindowHandle
$image = New-Object System.Drawing.Bitmap([int]$env:IMAGE_WIDTH,[int]$env:IMAGE_HEIGHT)
$graphics = [System.Drawing.Graphics]::FromImage($image)
$dc = $graphics.GetHdc()
$ok = [Capture]::PrintWindow($handle,$dc,3)
$graphics.ReleaseHdc($dc)
if (!$ok) {exit 1}
$image.Save($env:CAPTURE_PATH,[System.Drawing.Imaging.ImageFormat]::Png)"#;
            ensure!(
                Command::new("powershell.exe")
                    .args(["-NoProfile", "-NonInteractive", "-Command", script])
                    .env("EDITOR_PID", std::process::id().to_string())
                    .env("IMAGE_WIDTH", self.size[0].to_string())
                    .env("IMAGE_HEIGHT", self.size[1].to_string())
                    .env("CAPTURE_PATH", &output)
                    .status()?
                    .success(),
                "Window capture failed"
            );
        }
        ensure!(
            output.metadata()?.len() <= 45 * 1024 * 1024,
            "Screenshot too large"
        );
        let bytes = std::fs::read(&output)?;
        ensure!(
            bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "Expected PNG screenshot"
        );
        let size = [16, 20].map(|i| u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap()));
        ensure!(
            size == self.size,
            "Capture just the Etherisub window, expected {:?}, got {:?}",
            self.size,
            size
        );
        let info = json!({"path":output.to_str().context("Invalid output path")?,"width":size[0],"height":size[1],"expires_in_seconds":super::files::LIFETIME.as_secs()});
        files.keep(client, output)?;
        Ok(
            json!({"content":[{"type":"text","text":info.to_string()},{"type":"image","mimeType":"image/png","data":STANDARD.encode(bytes)}]}),
        )
    }
}

#[cfg(target_os = "linux")]
fn capture_x11(size: [u32; 2], output: &std::path::Path) -> Result<()> {
    use x11rb::{
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt, ImageFormat, MapState},
    };
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let pid = conn.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
    let clients = conn.intern_atom(false, b"_NET_CLIENT_LIST")?.reply()?.atom;
    let list = conn
        .get_property(false, root, clients, AtomEnum::WINDOW, 0, 4096)?
        .reply()?;
    let windows = match list.value32() {
        Some(ids) => ids.collect::<Vec<_>>(),
        None => conn.query_tree(root)?.reply()?.children,
    };
    for window in windows {
        let Ok(owner) = conn
            .get_property(false, window, pid, AtomEnum::CARDINAL, 0, 1)?
            .reply()
        else {
            continue;
        };
        if owner.value32().and_then(|mut values| values.next()) != Some(std::process::id()) {
            continue;
        }
        let geom = conn.get_geometry(window)?.reply()?;
        if [u32::from(geom.width), u32::from(geom.height)] != size
            || conn.get_window_attributes(window)?.reply()?.map_state != MapState::VIEWABLE
        {
            continue;
        }
        let image = conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                window,
                0,
                0,
                geom.width,
                geom.height,
                u32::MAX,
            )?
            .reply()?;
        let mut pixels = image.data;
        ensure!(
            matches!(image.depth, 24 | 32)
                && pixels.len() == size[0] as usize * size[1] as usize * 4,
            "Unsupported X11 pixel layout"
        );
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        image::save_buffer(output, &pixels, size[0], size[1], image::ColorType::Rgba8)?;
        return Ok(());
    }
    anyhow::bail!("No visible editor window of the requested size")
}
