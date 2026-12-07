//! Portapapeles compartido durante una sesión: texto e imágenes, en los dos sentidos.
//!
//! Cada lado vigila el número de secuencia del portapapeles de Windows (barato: no lo abre) y, cuando
//! cambia, envía lo copiado. Al recibir, lo escribe en el suyo y apunta el número resultante para no
//! reenviar su propia escritura (si no, los dos equipos se lo devolverían sin fin).

use lcv_proto::{ClipboardContent, Message};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::Duration;
use tracing::{info, warn};
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

/// Lo que cabe en un mensaje del protocolo (32 MiB) con margen.
const MAX_TEXT: usize = 8 * 1024 * 1024;
const MAX_PNG: usize = 24 * 1024 * 1024;

/// Secuencia del portapapeles tras la última escritura que vino del otro equipo.
static APPLIED_SEQ: AtomicU32 = AtomicU32::new(0);

/// Vigila el portapapeles mientras dure la sesión y entrega lo copiado a `send` (si devuelve
/// `false`, la conexión cayó y el hilo termina). Lo que ya estaba copiado al conectar no se envía.
pub fn spawn_watcher(on: Arc<AtomicBool>, stop: Arc<AtomicBool>, mut send: impl FnMut(Message) -> bool + Send + 'static) {
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || {
            let mut last = unsafe { GetClipboardSequenceNumber() };
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(300));
                let seq = unsafe { GetClipboardSequenceNumber() };
                if seq == last {
                    continue;
                }
                last = seq;
                if seq == APPLIED_SEQ.load(Ordering::Relaxed) || !on.load(Ordering::Relaxed) {
                    continue;
                }
                if let Some(content) = read() {
                    info!("portapapeles: enviando {}", describe(&content));
                    if !send(Message::Clipboard(content)) {
                        break;
                    }
                }
            }
        })
        .ok();
}

/// Deja en el portapapeles de este equipo lo copiado en el otro. En un hilo aparte: decodificar una
/// imagen grande no debe frenar la lectura del vídeo.
pub fn apply(content: ClipboardContent) {
    thread::Builder::new()
        .name("clipboard-apply".into())
        .spawn(move || {
            info!("portapapeles: recibido {}", describe(&content));
            if let Err(e) = write(content) {
                warn!("portapapeles: no se pudo escribir ({e})");
            }
            APPLIED_SEQ.store(unsafe { GetClipboardSequenceNumber() }, Ordering::Relaxed);
        })
        .ok();
}

fn describe(c: &ClipboardContent) -> String {
    match c {
        ClipboardContent::Text(t) => format!("texto de {} caracteres", t.chars().count()),
        ClipboardContent::Image { width, height, png } => format!("imagen {width}x{height} ({} KiB)", png.len() / 1024),
    }
}

/// Texto si lo hay (de una hoja de cálculo se prefiere el texto a su imagen), si no una imagen.
fn read() -> Option<ClipboardContent> {
    let mut cb = arboard::Clipboard::new().ok()?;
    if let Ok(text) = cb.get_text() {
        return (!text.is_empty() && text.len() <= MAX_TEXT).then_some(ClipboardContent::Text(text));
    }
    let img = cb.get_image().ok()?;
    let (width, height) = (img.width as u32, img.height as u32);
    let png = encode_png(width, height, &img.bytes)?;
    if png.len() > MAX_PNG {
        warn!("portapapeles: imagen de {width}x{height} demasiado grande para enviarla");
        return None;
    }
    Some(ClipboardContent::Image { width, height, png })
}

fn write(content: ClipboardContent) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    match content {
        ClipboardContent::Text(text) => cb.set_text(text).map_err(|e| e.to_string()),
        ClipboardContent::Image { png, .. } => {
            let (width, height, rgba) = decode_png(&png).ok_or("PNG no válido")?;
            let img = arboard::ImageData { width: width as usize, height: height as usize, bytes: rgba.into() };
            cb.set_image(img).map_err(|e| e.to_string())
        }
    }
}

pub(crate) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    // Rápida: una captura 4K tarda décimas en vez de segundos y en red local el tamaño importa poco.
    enc.set_compression(png::Compression::Fast);
    enc.write_header().ok()?.write_image_data(rgba).ok()?;
    Some(out)
}

fn decode_png(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    buf.truncate(info.buffer_size());
    Some((info.width, info.height, buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_roundtrip() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0];
        let png = encode_png(3, 1, &rgba).unwrap();
        assert_eq!(decode_png(&png).unwrap(), (3, 1, rgba.to_vec()));
    }
}
