use std::ffi::{c_int, c_void};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const KEEP: Duration = Duration::from_secs(48 * 60 * 60);
const RESCAN: Duration = Duration::from_secs(15 * 60);

mod annotation;

pub type WakeFrame = crate::sense::preview::PreviewFrame;

pub struct WakeImages(SyncSender<(SystemTime, WakeFrame)>);

impl WakeImages {
    pub fn spawn(data_dir: &Path) -> io::Result<Self> {
        let dir = data_dir.join("wake-images");
        fs::create_dir_all(&dir)?;
        let (tx, rx) = mpsc::sync_channel(4);
        std::thread::Builder::new()
            .name("visor-wake-images".into())
            .spawn(move || run(dir, rx))?;
        Ok(Self(tx))
    }

    pub fn record(&self, frame: WakeFrame) {
        if self.0.try_send((SystemTime::now(), frame)).is_err() {
            tracing::warn!("wake image worker could not accept a frame");
        }
    }
}

fn run(dir: PathBuf, rx: mpsc::Receiver<(SystemTime, WakeFrame)>) {
    loop {
        let next = match prune(&dir, SystemTime::now()) {
            Ok(delay) => delay,
            Err(error) => {
                tracing::warn!(%error, "could not prune wake images");
                RESCAN
            }
        };
        match rx.recv_timeout(next) {
            Ok((at, frame)) => {
                if let Err(error) = save(&dir, at, frame) {
                    tracing::warn!(%error, "could not save wake image");
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn prune(dir: &Path, now: SystemTime) -> io::Result<Duration> {
    let mut next = RESCAN;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(captured) = entry.file_name().to_str().and_then(captured_at) else {
            continue;
        };
        if !entry.file_type()?.is_file() {
            continue;
        }
        let age = now.duration_since(captured).unwrap_or_default();
        if age >= KEEP {
            if let Err(error) = fs::remove_file(entry.path()) {
                tracing::warn!(%error, "could not remove expired wake image");
            }
        } else {
            next = next.min(KEEP - age);
        }
    }
    Ok(next)
}

fn captured_at(name: &str) -> Option<SystemTime> {
    let (stem, extension) = name.strip_prefix("wake-")?.rsplit_once('.')?;
    if !matches!(extension, "jxl" | "jpg") {
        return None;
    }
    let (secs, nanos) = stem.split_once('-')?;
    let nanos: u32 = nanos.parse().ok()?;
    if nanos >= 1_000_000_000 {
        return None;
    }
    UNIX_EPOCH.checked_add(Duration::new(secs.parse().ok()?, nanos))
}

fn image_name(at: Duration) -> String {
    format!("wake-{}-{:09}.jxl", at.as_secs(), at.subsec_nanos())
}

fn save(dir: &Path, at: SystemTime, mut frame: WakeFrame) -> io::Result<()> {
    if let Err(error) = annotation::draw(&mut frame) {
        tracing::warn!(%error, "saving wake image without detection annotations");
    }
    let bytes = encode(frame)?;
    let at = at.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    let path = dir.join(image_name(at));
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(error) = out.write_all(&bytes) {
        drop(out);
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    tracing::info!(file = %path.display(), "saved wake image");
    Ok(())
}

unsafe extern "C" {
    fn visor_encode_wake_jxl(
        pixels: *const u8,
        len: usize,
        width: u32,
        height: u32,
        write: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> c_int,
        context: *mut c_void,
    ) -> c_int;
}

unsafe extern "C" fn append_jxl(context: *mut c_void, data: *const u8, len: usize) -> c_int {
    // SAFETY: encode passes its live Vec as the context. The shim supplies a live
    // output buffer and invokes this callback synchronously for each chunk.
    let (bytes, chunk) = unsafe {
        (
            &mut *context.cast::<Vec<u8>>(),
            std::slice::from_raw_parts(data, len),
        )
    };
    if bytes.try_reserve(len).is_err() {
        return 0;
    }
    bytes.extend_from_slice(chunk);
    1
}

fn encode(frame: WakeFrame) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::<u8>::new();
    // SAFETY: the frame and destination live until the synchronous encoder returns.
    let ok = unsafe {
        visor_encode_wake_jxl(
            frame.luma.as_ptr(),
            frame.luma.len(),
            frame.width,
            frame.height,
            append_jxl,
            std::ptr::from_mut(&mut bytes).cast(),
        )
    };
    if ok == 0 {
        return Err(io::Error::other("JPEG XL encoding failed"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_rejects_a_missing_pixel_plane() {
        assert!(
            encode(WakeFrame {
                width: 8,
                height: 8,
                luma: Vec::new(),
                faces: Vec::new(),
                people: Vec::new(),
            })
            .is_err()
        );
    }

    #[test]
    fn compression_shrinks_a_noisy_grayscale_frame() -> io::Result<()> {
        let (width, height) = (640, 480);
        let mut noise = 7_u32;
        let luma: Vec<u8> = (0..width * height)
            .map(|pixel| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let (x, y) = (pixel % width, pixel / width);
                (32 + x / 5 + y / 8 + (noise >> 28) as usize) as u8
            })
            .collect();
        let compressed = encode(WakeFrame {
            width: width as u32,
            height: height as u32,
            luma,
            faces: Vec::new(),
            people: Vec::new(),
        })?;
        assert!(
            compressed.len() < width * height / 2,
            "{} encoded bytes for a {width}×{height} frame",
            compressed.len(),
        );
        Ok(())
    }

    #[test]
    fn pruning_deletes_expired_wake_photos_and_keeps_recent_and_unrelated_files() -> io::Result<()>
    {
        let dir = std::env::temp_dir().join(format!("visor-wake-prune-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let remaining = Duration::from_secs(30);
        let old_jxl = dir.join(image_name(now - KEEP)).with_extension("jxl");
        let old_jpeg = old_jxl.with_extension("jpg");
        let recent = dir
            .join(image_name(now - KEEP + remaining))
            .with_extension("jxl");
        let recent_jpeg = recent.with_extension("jpg");
        let unrelated = dir.join("wake-1-1000000000.jpg");
        for file in [&old_jxl, &old_jpeg, &recent, &recent_jpeg, &unrelated] {
            fs::File::create(file)?;
        }
        assert_eq!(prune(&dir, UNIX_EPOCH + now)?, remaining);
        assert!(!old_jxl.exists());
        assert!(!old_jpeg.exists());
        assert!(recent.exists());
        assert!(recent_jpeg.exists());
        assert!(unrelated.exists());
        fs::remove_file(recent)?;
        fs::remove_file(recent_jpeg)?;
        fs::remove_file(unrelated)?;
        fs::remove_dir(dir)
    }

    #[test]
    fn wake_frame_is_written_as_jpeg_xl() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("visor-wake-jxl-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let at = Duration::from_secs(123);
        save(
            &dir,
            UNIX_EPOCH + at,
            WakeFrame {
                width: 320,
                height: 240,
                luma: vec![125; 320 * 240],
                faces: vec![crate::sense::preview::FaceBox {
                    x: 80,
                    y: 60,
                    w: 40,
                    h: 50,
                }],
                people: Vec::new(),
            },
        )?;
        let photo = dir.join("wake-123-000000000.jxl");
        assert!(fs::read(&photo)?.starts_with(&[0xff, 0x0a]));
        fs::remove_file(photo)?;
        fs::remove_dir(dir)
    }
}
