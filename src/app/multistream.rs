use super::*;
use crate::services::discovery::ChannelCard;

#[derive(Default)]
pub(super) struct Multistream {
    pub(super) active: bool,
    pub(super) input: String,
    pub(super) tiles: Vec<Tile>,
    pub(super) audible: Option<usize>,
    pub(super) error: String,
    pub(super) featured: bool,
    pub(super) split: [Option<f32>; 3],
    pub(super) theater: bool,
    pub(super) chat_open: bool,
    pub(super) chat_channel: Option<String>,
    pub(super) shared_open: bool,
    pub(super) shared: Vec<ChannelCard>,
    pub(super) shared_pending: Option<(u64, bool)>,
    pub(super) shared_error: Option<String>,
    pub(super) shared_checked: bool,
    main_muted: bool,
}

pub(super) struct Tile {
    pub(super) channel: String,
    pub(super) player: Rc<dyn Playback>,
    pub(super) window: VideoWindow,
    pub(super) status: String,
    pub(super) paused: bool,
    pub(super) chat: LiveChat,
}

impl Multistream {
    pub(super) fn chat_index(&self) -> Option<usize> {
        let login = self.chat_channel.as_deref()?;
        self.tiles.iter().position(|tile| tile.channel == login)
    }

    pub(super) fn poll(&mut self) {
        for tile in &mut self.tiles {
            for event in tile.player.take_events() {
                match event {
                    PlayerEvent::Playing => tile.status.clear(),
                    PlayerEvent::Ended => tile.status = "Эфир завершён".into(),
                    PlayerEvent::Offline => tile.status = "Сейчас не в эфире".into(),
                    PlayerEvent::Error(error) | PlayerEvent::WebViewFailed(error) => {
                        tile.status = error
                    }
                    PlayerEvent::State(state) => tile.paused = state.paused,
                    _ => {}
                }
            }
        }
    }
}

impl Desk {
    pub(super) fn open_multistream(&mut self) -> Result<()> {
        self.window.dock()?;
        let p = self
            .player
            .as_ref()
            .context(crate::i18n::text("Плеер не открыт"))?;
        if p.audio_only() {
            p.set_audio_only(false)?;
        }
        self.multistream = Multistream {
            active: true,
            theater: self.prefs.theater,
            chat_open: self.chat_open,
            main_muted: self.muted,
            audible: (!self.muted).then_some(0),
            ..Default::default()
        };
        self.find_shared_streams(true);
        Ok(())
    }

    pub(super) fn find_shared_streams(&mut self, auto_add: bool) {
        if self.state.login.is_none() || self.multistream.shared_pending.is_some() {
            return;
        }
        let token = rand::random::<u64>();
        self.multistream.shared_pending = Some((token, auto_add));
        self.multistream.shared_error = None;
        let login = self.channel_login.clone();
        let id = self
            .state
            .channel
            .as_ref()
            .filter(|ch| ch.login == login)
            .map(|ch| ch.id.clone());
        self.job(move |service| {
            let result = (|| {
                let id = match id {
                    Some(id) => id,
                    None => service.channel(&login)?.id,
                };
                service.shared_live_streams(&id)
            })();
            Event::SharedStreams(token, reply(result))
        });
    }

    pub(super) fn finish_shared_streams(&mut self, token: u64, result: Reply<Vec<ChannelCard>>) {
        let Some((pending, auto_add)) = self.multistream.shared_pending else {
            return;
        };
        if token != pending || !self.multistream.active {
            return;
        }
        self.multistream.shared_pending = None;
        self.multistream.shared_checked = true;
        let channels = match result {
            Ok(channels) => channels,
            Err(error) => {
                self.multistream.shared_error = Some(error);
                return;
            }
        };
        if auto_add {
            for channel in &channels {
                if self.multistream.tiles.len() >= 3 {
                    break;
                }
                if !self
                    .multistream
                    .tiles
                    .iter()
                    .any(|tile| tile.channel == channel.login)
                {
                    if let Err(error) = self.add_stream_channel(&channel.login) {
                        self.multistream.error = error.to_string();
                        break;
                    }
                }
            }
        }
        self.multistream.shared = channels;
    }

    pub(super) fn close_multistream(&mut self) {
        if self.multistream.active {
            let state = std::mem::take(&mut self.multistream);
            self.set_fullscreen(false);
            if let Some(player) = &self.player {
                let result = player.set_muted(state.main_muted);
                self.report(result);
            }
            self.muted = state.main_muted;
        }
    }

    pub(super) fn add_stream(&mut self) -> Result<()> {
        let channel = channel_input(&self.multistream.input)?;
        self.add_stream_channel(&channel)?;
        self.multistream.input.clear();
        Ok(())
    }

    pub(super) fn add_stream_channel(&mut self, channel: &str) -> Result<()> {
        let channel = channel_input(channel)?;
        anyhow::ensure!(
            self.multistream.tiles.len() < 3,
            "{}",
            crate::i18n::text("В сетке можно открыть до четырёх каналов")
        );
        anyhow::ensure!(
            channel != self.channel_login
                && self.multistream.tiles.iter().all(|t| t.channel != channel),
            "{}",
            crate::i18n::text("Канал уже открыт в сетке")
        );
        let window = self.window.sibling()?;
        let options = crate::preferences::HlsSettings {
            upscale: crate::player::Upscale::Off,
            nvidia_vsr: false,
            deblock: 0,
            catch_up_live: false,
            ..self.prefs.hls.clone()
        };
        let player: Rc<dyn Playback> = Rc::new(HlsPlayer::with_archive(
            window.handle(),
            self.ctx.clone(),
            &options,
            false,
        )?);
        window.attach(&player, self.prefs.minimize);
        player.set_volume(self.prefs.volume)?;
        player.set_muted(true)?;
        player.open_channel(&channel)?;
        self.multistream.tiles.push(Tile {
            channel,
            player,
            window,
            status: "Подключение…".into(),
            paused: false,
            chat: LiveChat::default(),
        });
        Ok(())
    }

    pub(super) fn select_grid_audio(&mut self, next: Option<usize>) -> Result<()> {
        if let Some(old) = self.multistream.audible {
            self.grid_player(old)?.set_muted(true)?;
            self.multistream.audible = None;
        }
        if let Some(index) = next {
            let p = self.grid_player(index)?;
            p.set_volume(self.prefs.volume)?;
            p.set_muted(false)?;
            self.multistream.audible = Some(index);
        }
        Ok(())
    }

    pub(super) fn grid_player(&self, index: usize) -> Result<&Rc<dyn Playback>> {
        if index == 0 {
            self.player
                .as_ref()
                .context(crate::i18n::text("Плеер не открыт"))
        } else {
            Ok(&self.multistream.tiles[index - 1].player)
        }
    }

    pub(super) fn remove_stream(&mut self, index: usize) -> Result<()> {
        let tile = self.multistream.tiles.remove(index - 1);
        if self.multistream.chat_channel.as_ref() == Some(&tile.channel) {
            self.multistream.chat_channel = None;
        }
        if let Some(selected) = self.multistream.audible {
            if selected == index {
                self.multistream.audible = None;
                self.select_grid_audio(Some(0))?;
            } else if selected > index {
                self.multistream.audible = Some(selected - 1);
            }
        }
        Ok(())
    }
}
