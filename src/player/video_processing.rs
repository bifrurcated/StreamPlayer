use super::{Player, Upscale};
use anyhow::{Context, Result};
use std::{ffi::CStr, path::PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UpscaleAlgorithm {
    #[default]
    Standard,
    Fsr1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoProcessing {
    pub upscale: Upscale,
    pub upscale_algorithm: UpscaleAlgorithm,
    pub nvidia_vsr: bool,
    pub deblock: u8,
}

impl VideoProcessing {
    fn target(self) -> Upscale {
        if self.nvidia_vsr && self.upscale == Upscale::Off {
            Upscale::FullHd
        } else {
            self.upscale
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RtxStatus {
    #[default]
    Off,
    WaitingForVideo,
    WaitingForDriver,
    AtTarget,
    Accepted,
    Fallback,
}

impl RtxStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "",
            Self::WaitingForVideo => crate::i18n::text("RTX VSR подключится после открытия видео."),
            Self::WaitingForDriver => crate::i18n::text("RTX VSR · ждём подтверждения драйвера"),
            Self::AtTarget => {
                crate::i18n::text("Для RTX VSR выберите цель выше разрешения потока.")
            }
            Self::Accepted => crate::i18n::text("RTX VSR · драйвер принял запрос"),
            Self::Fallback => crate::i18n::text("RTX VSR недоступен · используется апскейл GPU"),
        }
    }

    pub(super) fn from_log(prefix: &str, text: &str) -> Option<Self> {
        if !prefix.contains("d3d11vpp") {
            return None;
        }
        if text.contains("Failed to enable NVIDIA RTX Super Resolution")
            || text.contains("Failed to create D3D11 video processor")
            || text.contains("Could not create ID3D11VideoProcessor")
            || text.contains("VideoProcessorBlt failed")
        {
            Some(Self::Fallback)
        } else if text.contains("NVIDIA RTX Super Resolution enabled") {
            Some(Self::Accepted)
        } else {
            None
        }
    }
}

#[derive(Default)]
pub(super) struct ProcessingState {
    requested: VideoProcessing,
    rtx_status: RtxStatus,
    attempted: Option<(u16, u16)>,
    filter_attached: bool,
    shader_key: Option<ShaderKey>,
}

#[derive(PartialEq, Eq)]
struct ShaderKey {
    target: Upscale,
    algorithm: UpscaleAlgorithm,
    deblock: u8,
    source_size: Option<(u16, u16)>,
}

fn rtx_scale(target: Upscale, (width, height): (u16, u16)) -> f64 {
    let (target_width, target_height) = target.dimensions().unwrap_or((1920, 1080));
    // Keep the RTX pass within a 4K texture. The render shader can finish 8K scaling.
    let w = f64::from(target_width.min(3840)) / f64::from(width);
    let h = f64::from(target_height.min(2160)) / f64::from(height);
    w.min(h).max(1.)
}

fn shader_file(name: &str, source: &str) -> Result<PathBuf> {
    let dir = crate::app_data::directory().join("shaders");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(name);
    if std::fs::read_to_string(&file).ok().as_deref() != Some(source) {
        let pending = file.with_extension(format!("{}.tmp", rand::random::<u64>()));
        std::fs::write(&pending, source)?;
        if let Err(error) = std::fs::rename(&pending, &file) {
            let _ = std::fs::remove_file(&pending);
            return Err(error).context(crate::i18n::text("Не удалось подготовить GPU-шейдер"));
        }
    }
    Ok(file)
}

fn deblock_shader(strength: u8, source_size: Option<(u16, u16)>) -> String {
    let size = source_size.map_or_else(
        || "HOOKED_size".to_owned(),
        |(w, h)| format!("vec2({w}.0, {h}.0)"),
    );
    let fragment = include_str!("../../assets/deblock.glsl");
    format!(
        "//!HOOK MAIN\n//!BIND HOOKED\n//!DESC Stream Player deblock\n\
         #define DEBLOCK_SOURCE_SIZE {size}\n#define DEBLOCK_STRENGTH {:.2}\n{fragment}\n",
        f32::from(strength) / 100.,
    )
}

fn upscale_shader(width: u16, height: u16, algorithm: UpscaleAlgorithm) -> String {
    let (save, label, fragment) = match algorithm {
        UpscaleAlgorithm::Standard => (
            "",
            format!("Stream Player upscale {width}x{height}"),
            include_str!("../../assets/upscale.glsl"),
        ),
        UpscaleAlgorithm::Fsr1 => (
            "//!SAVE FSR1_EASU\n",
            "Stream Player FSR 1 EASU".into(),
            include_str!("../../assets/fsr1-easu.glsl"),
        ),
    };
    // Only the pass for the limiting dimension runs. Both skip downscaling.
    let header = format!("//!HOOK MAIN\n//!BIND HOOKED\n{save}//!DESC {label}\n");
    let mut shader = format!(
        "{header}//!WHEN HOOKED.w {width} < HOOKED.w {height} * HOOKED.h {width} * < ! *\n\
         //!WIDTH {width}\n//!HEIGHT HOOKED.h {width} * HOOKED.w /\n{fragment}\n\
         {header}//!WHEN HOOKED.h {height} < HOOKED.w {height} * HOOKED.h {width} * < *\n\
         //!WIDTH HOOKED.w {height} * HOOKED.h /\n//!HEIGHT {height}\n{fragment}\n"
    );
    if algorithm == UpscaleAlgorithm::Fsr1 {
        let rcas = include_str!("../../assets/fsr1-rcas.glsl");
        shader.push_str(&format!(
            "//!HOOK MAIN\n//!BIND FSR1_EASU\n//!DESC Stream Player FSR 1 RCAS\n\
             //!WHEN HOOKED.w {width} < HOOKED.h {height} < *\n\
             //!WIDTH FSR1_EASU.w\n//!HEIGHT FSR1_EASU.h\n{rcas}\n"
        ));
    }
    shader
}

impl Player {
    pub fn rtx_status(&self) -> RtxStatus {
        self.processing.rtx_status
    }

    pub fn set_video_processing(&mut self, settings: VideoProcessing) -> Result<()> {
        let old = self.processing.requested;
        if settings == old {
            return Ok(());
        }
        if old.nvidia_vsr != settings.nvidia_vsr {
            let level = if settings.nvidia_vsr { c"v" } else { c"no" };
            self.api
                .check(unsafe { (self.api.request_log_messages)(self.core, level.as_ptr()) })?;
            if settings.nvidia_vsr {
                // On hybrid laptops the default D3D11 adapter may be the iGPU.
                // mpv validates the prefix and keeps the default if it is unavailable.
                let _ = self.set(c"d3d11-adapter", "NVIDIA");
            } else {
                self.remove_rtx_filter()?;
                self.set(c"d3d11-adapter", "")?;
            }
        }
        if old.nvidia_vsr != settings.nvidia_vsr || old.target() != settings.target() {
            self.processing.attempted = None;
        }
        self.processing.requested = settings;
        self.sync_rtx_filter()?;
        self.sync_processing_shaders()
    }

    fn video_size(&self) -> Option<(u16, u16)> {
        fn dimension(player: &Player, key: &CStr) -> Option<u16> {
            let value = player.number(key)?;
            (value >= 1. && value <= f64::from(u16::MAX)).then_some(value as u16)
        }
        Some((
            dimension(self, c"video-dec-params/w")?,
            dimension(self, c"video-dec-params/h")?,
        ))
    }

    fn remove_rtx_filter(&mut self) -> Result<()> {
        if self.processing.filter_attached {
            self.command(&["vf", "remove", "@desk-rtx"])?;
            self.processing.filter_attached = false;
        }
        Ok(())
    }

    fn sync_rtx_filter(&mut self) -> Result<()> {
        let requested = self.processing.requested;
        if !requested.nvidia_vsr {
            self.remove_rtx_filter()?;
            self.processing.rtx_status = RtxStatus::Off;
            return Ok(());
        }
        let Some(source) = self.video_size() else {
            self.processing.rtx_status = RtxStatus::WaitingForVideo;
            return Ok(());
        };
        if self.processing.attempted == Some(source) {
            return Ok(());
        }
        self.remove_rtx_filter()?;
        self.processing.attempted = Some(source);
        let scale = rtx_scale(requested.target(), source);
        if scale <= 1. {
            self.processing.rtx_status = RtxStatus::AtTarget;
            return Ok(());
        }
        let filter = format!("@desk-rtx:d3d11vpp=scale={scale:.8}:scaling-mode=nvidia");
        match self.command(&["vf", "add", &filter]) {
            Ok(()) => {
                self.processing.filter_attached = true;
                self.processing.rtx_status = RtxStatus::WaitingForDriver;
            }
            Err(error) => {
                self.processing.rtx_status = RtxStatus::Fallback;
                crate::diagnostics::log(
                    serde_json::json!({"event":"rtx-vsr-fallback","error":error.to_string()}),
                );
            }
        }
        Ok(())
    }

    pub(super) fn reset_rtx_for_load(&mut self) -> Result<()> {
        if self.processing.requested.nvidia_vsr {
            self.remove_rtx_filter()?;
            self.processing.attempted = None;
            self.processing.rtx_status = RtxStatus::WaitingForVideo;
            self.sync_processing_shaders()?;
        }
        Ok(())
    }

    pub(super) fn update_processing(
        &mut self,
        video_changed: bool,
        driver_status: Option<RtxStatus>,
    ) -> Result<()> {
        if self.processing.requested.nvidia_vsr {
            if let Some(status) = driver_status.filter(|_| self.processing.filter_attached) {
                self.processing.rtx_status = status;
                if status == RtxStatus::Fallback {
                    self.remove_rtx_filter()?;
                }
                crate::diagnostics::log(
                    serde_json::json!({"event":"rtx-vsr","status":format!("{status:?}")}),
                );
            }
            if video_changed {
                self.sync_rtx_filter()?;
            }
            if video_changed || driver_status.is_some() {
                self.sync_processing_shaders()?;
            }
        }
        Ok(())
    }

    fn sync_processing_shaders(&mut self) -> Result<()> {
        let config = self.processing.requested;
        let strength = config.deblock.min(100);
        let source_size = if strength > 0 && self.processing.filter_attached {
            self.processing.attempted
        } else {
            None
        };
        let mut target = config.target();
        if self.processing.rtx_status == RtxStatus::Accepted && target != Upscale::Uhd8 {
            target = Upscale::Off;
        }
        let algorithm = if config.nvidia_vsr {
            UpscaleAlgorithm::Standard
        } else {
            config.upscale_algorithm
        };
        let key = ShaderKey {
            target,
            algorithm,
            deblock: strength,
            source_size,
        };
        if self.processing.shader_key.as_ref() == Some(&key) {
            return Ok(());
        }
        let deblock = if strength > 0 {
            let source_tag =
                source_size.map_or_else(|| "native".into(), |(w, h)| format!("{w}x{h}"));
            Some(shader_file(
                &format!("deblock-v1-{strength}-{source_tag}.glsl"),
                &deblock_shader(strength, source_size),
            )?)
        } else {
            None
        };
        let upscale = target
            .dimensions()
            .map(|(w, h)| {
                let filename = match algorithm {
                    UpscaleAlgorithm::Standard => format!("upscale-v1-{h}.glsl"),
                    UpscaleAlgorithm::Fsr1 => format!("fsr1-v1-{h}.glsl"),
                };
                shader_file(&filename, &upscale_shader(w, h, algorithm))
            })
            .transpose()?;
        self.processing.shader_key = None;
        self.command(&["change-list", "glsl-shaders", "clr", ""])?;
        for path in [deblock, upscale].into_iter().flatten() {
            let path = path
                .to_str()
                .context(crate::i18n::text("Не удалось прочитать путь к GPU-шейдеру"))?;
            self.command(&["change-list", "glsl-shaders", "append", path])?;
        }
        self.processing.shader_key = Some(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtx_scaling_preserves_aspect_and_caps_the_hardware_pass_at_4k() {
        assert_eq!(rtx_scale(Upscale::FullHd, (1280, 720)), 1.5);
        assert_eq!(rtx_scale(Upscale::Uhd8, (1280, 720)), 3.);
        assert_eq!(rtx_scale(Upscale::FullHd, (2560, 1440)), 1.);
        assert_eq!(rtx_scale(Upscale::FullHd, (1280, 640)), 1.5);
        assert_eq!(rtx_scale(Upscale::FullHd, (720, 1080)), 1.);
    }

    #[test]
    fn rtx_driver_result_is_distinct_from_accepting_the_filter_command() {
        assert_eq!(
            RtxStatus::from_log("d3d11vpp", "NVIDIA RTX Super Resolution enabled."),
            Some(RtxStatus::Accepted)
        );
        assert_eq!(
            RtxStatus::from_log(
                "d3d11vpp",
                "Failed to enable NVIDIA RTX Super Resolution: E_FAIL"
            ),
            Some(RtxStatus::Fallback)
        );
        assert_eq!(
            RtxStatus::from_log("cplayer", "NVIDIA RTX Super Resolution enabled."),
            None
        );
    }
}
