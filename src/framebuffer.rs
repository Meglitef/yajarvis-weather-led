use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const LED_COUNT: usize = 89;
pub const PANEL_LED_COUNT: usize = 84;
pub const LOGO_START: usize = 84;
pub const BYTES_PER_PIXEL: usize = 4;
pub const FB_BYTES: usize = LED_COUNT * BYTES_PER_PIXEL; // 356
pub const MAX_CHANNEL: u8 = 30;
pub const QUIET_DURATION: Duration = Duration::from_millis(400);

pub type Frame = [u8; FB_BYTES];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelState {
    Showing,
    Yielded,
    Off,
}

/// Ограничивает RGB диапазоном 0..=30 и всегда обнуляет белый канал W.
pub fn clamp_frame(raw: &[u8; FB_BYTES]) -> Frame {
    let mut out = [0u8; FB_BYTES];
    for i in 0..LED_COUNT {
        let base = i * BYTES_PER_PIXEL;
        out[base] = raw[base].min(MAX_CHANNEL);
        out[base + 1] = raw[base + 1].min(MAX_CHANNEL);
        out[base + 2] = raw[base + 2].min(MAX_CHANNEL);
        out[base + 3] = 0;
    }
    out
}

pub trait FrameBuffer: Send {
    fn read_frame(&mut self) -> io::Result<Frame>;
    fn write_frame(&mut self, frame: &Frame) -> io::Result<()>;
}

pub struct LinuxFb {
    path: PathBuf,
    file: std::fs::File,
}

impl LinuxFb {
    pub fn open(dev_path: &str, sysfs_dir: &str) -> io::Result<Self> {
        Self::verify_sysfs(Path::new(sysfs_dir))?;
        let file = OpenOptions::new().read(true).write(true).open(dev_path)?;
        Ok(Self {
            path: PathBuf::from(dev_path),
            file,
        })
    }

    fn verify_sysfs(sysfs_dir: &Path) -> io::Result<()> {
        let read_trim = |name: &str| -> io::Result<String> {
            Ok(std::fs::read_to_string(sysfs_dir.join(name))?
                .trim()
                .to_string())
        };

        for (attr, expected) in [
            ("name", "YNDX LED screen"),
            ("virtual_size", "89,1"),
            ("bits_per_pixel", "32"),
            ("stride", "356"),
        ] {
            let actual = read_trim(attr)?;
            if actual != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected {attr}: {actual}"),
                ));
            }
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl FrameBuffer for LinuxFb {
    fn read_frame(&mut self) -> io::Result<Frame> {
        let mut buf = [0u8; FB_BYTES];
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn write_frame(&mut self, frame: &Frame) -> io::Result<()> {
        let safe = clamp_frame(frame);
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&safe)?;
        self.file.flush()
    }
}

#[derive(Debug)]
pub struct MockFb {
    pub buffer: Frame,
    pub writes: usize,
}

impl Default for MockFb {
    fn default() -> Self {
        Self {
            buffer: [0u8; FB_BYTES],
            writes: 0,
        }
    }
}

impl FrameBuffer for MockFb {
    fn read_frame(&mut self) -> io::Result<Frame> {
        Ok(self.buffer)
    }

    fn write_frame(&mut self, frame: &Frame) -> io::Result<()> {
        self.buffer = clamp_frame(frame);
        self.writes += 1;
        Ok(())
    }
}

impl<T: FrameBuffer + ?Sized> FrameBuffer for Box<T> {
    fn read_frame(&mut self) -> io::Result<Frame> {
        (**self).read_frame()
    }

    fn write_frame(&mut self, frame: &Frame) -> io::Result<()> {
        (**self).write_frame(frame)
    }
}

/// Управляет совместным доступом к /dev/fb0 по модели Showing / Yielded / Off.
pub struct PanelGuard<FB: FrameBuffer> {
    fb: FB,
    state: PanelState,
    last_written: Option<Frame>,
    last_observed_external: Option<Frame>,
    last_external_change: Option<Instant>,
    dialog_active: bool,
}

impl<FB: FrameBuffer> PanelGuard<FB> {
    pub fn new(fb: FB) -> Self {
        Self {
            fb,
            state: PanelState::Off,
            last_written: None,
            last_observed_external: None,
            last_external_change: None,
            dialog_active: false,
        }
    }

    pub fn state(&self) -> PanelState {
        self.state
    }

    pub fn set_dialog_active(&mut self, active: bool, yield_dialog: bool) {
        self.dialog_active = active;
        if active && yield_dialog {
            self.last_external_change = Some(Instant::now());
            self.state = PanelState::Yielded;
        }
    }

    pub fn present_at(
        &mut self,
        frame: &Frame,
        now: Instant,
        yield_dialog: bool,
    ) -> io::Result<PanelState> {
        let current = self.fb.read_frame()?;
        let differs_from_ours = match self.last_written {
            Some(prev) => current != prev,
            None => current != [0u8; FB_BYTES],
        };

        if differs_from_ours {
            let is_new_external = self.last_observed_external != Some(current);
            self.last_observed_external = Some(current);
            if is_new_external || self.last_external_change.is_none() {
                self.last_external_change = Some(now);
            }
        } else {
            self.last_observed_external = None;
        }

        if yield_dialog && self.dialog_active {
            self.state = PanelState::Yielded;
            return Ok(self.state);
        }

        if yield_dialog
            && let Some(changed_at) = self.last_external_change
            && now.saturating_duration_since(changed_at) < QUIET_DURATION
        {
            self.state = PanelState::Yielded;
            return Ok(self.state);
        }

        let safe = clamp_frame(frame);
        self.fb.write_frame(&safe)?;
        self.last_written = Some(safe);
        self.last_observed_external = None;
        self.last_external_change = None;
        self.state = PanelState::Showing;
        Ok(self.state)
    }

    pub fn release_if_ours(&mut self) -> io::Result<bool> {
        let Some(ours) = self.last_written else {
            self.state = PanelState::Off;
            return Ok(false);
        };
        if self.fb.read_frame()? == ours {
            self.fb.write_frame(&[0u8; FB_BYTES])?;
            self.last_written = None;
            self.last_observed_external = None;
            self.state = PanelState::Off;
            return Ok(true);
        }
        self.state = PanelState::Off;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_enforces_limit_and_zero_white() {
        let mut raw = [0u8; FB_BYTES];
        raw[0] = 255;
        raw[1] = 80;
        raw[2] = 30;
        raw[3] = 200;

        let safe = clamp_frame(&raw);
        assert_eq!(safe.len(), 356);
        assert_eq!(&safe[0..4], &[30, 30, 30, 0]);
    }

    #[test]
    fn yields_on_external_frame_and_releases_only_ours() {
        let mut mock = MockFb::default();
        mock.buffer[0] = 25;
        mock.buffer[3] = 10;

        let mut guard = PanelGuard::new(mock);
        let t0 = Instant::now();

        let mut desired = [0u8; FB_BYTES];
        desired[0] = 200;
        desired[3] = 150;

        assert_eq!(
            guard.present_at(&desired, t0, true).unwrap(),
            PanelState::Yielded
        );
        assert_eq!(guard.fb.writes, 0);

        assert_eq!(
            guard
                .present_at(&desired, t0 + Duration::from_millis(450), true)
                .unwrap(),
            PanelState::Showing
        );
        assert_eq!(guard.fb.buffer[0], 30);
        assert_eq!(guard.fb.buffer[3], 0);

        guard.fb.buffer[8] = 12;
        assert!(!guard.release_if_ours().unwrap());
        assert_eq!(guard.fb.buffer[8], 12);
    }

    #[test]
    #[test]
    fn panel_guard_state_transitions_via_state_method() {
        let mut guard = PanelGuard::new(MockFb::default());
        assert_eq!(guard.state(), PanelState::Off);

        guard.set_dialog_active(true, true);
        assert_eq!(guard.state(), PanelState::Yielded);

        guard.set_dialog_active(false, true);
        let frame = [10u8; FB_BYTES];
        let t0 = Instant::now();

        // Внутри окна тишины 400 мс после диалога панель остаётся в Yielded
        assert_eq!(
            guard.present_at(&frame, t0, true).unwrap(),
            PanelState::Yielded
        );
        assert_eq!(guard.state(), PanelState::Yielded);

        // После истечения QUIET_DURATION переходим в Showing
        let state = guard
            .present_at(
                &frame,
                t0 + QUIET_DURATION + Duration::from_millis(50),
                true,
            )
            .unwrap();
        assert_eq!(state, PanelState::Showing);
        assert_eq!(guard.state(), PanelState::Showing);

        assert!(guard.release_if_ours().unwrap());
        assert_eq!(guard.state(), PanelState::Off);
    }
}
