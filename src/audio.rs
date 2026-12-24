//! Background music. The player has a thread of its own: opening a sound device
//! or a track may take a while, and the next track has to start whether or not
//! the window is drawn (a minimised one is not).
use anyhow::{bail, Context, Result};
use eframe::egui;
use rand::seq::SliceRandom;
use rodio::{
    cpal::traits::{DeviceTrait, HostTrait},
    Decoder, OutputStream, OutputStreamHandle, Sink, Source,
};
use std::{
    collections::HashSet,
    fs::File,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, RecvTimeoutError, Sender},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};

/// How often the player sees whether a track has ended.
const TICK: Duration = Duration::from_millis(200);
/// A track that stands still this long has lost its sound device (headphones
/// pulled out) or its decoder.
const STALLED: Duration = Duration::from_secs(4);
/// A track that has played this long since is over its trouble.
const SETTLED: Duration = Duration::from_secs(10);
/// How long a paused player keeps the sound device open: an open one keeps the
/// computer from going to sleep.
const KEPT_OPEN: Duration = Duration::from_secs(10);
/// How often the system's choice of sound device is looked at.
const DEVICE_LOOK: Duration = Duration::from_secs(2);

enum Command {
    List(Vec<PathBuf>),
    Shuffle(bool),
    Volume(f32),
    Play(bool),
}
/// What the player tells the window.
#[derive(Default)]
struct Shown {
    playing: bool,
    track: Option<PathBuf>,
    error: Option<String>,
}
type Told = Arc<Mutex<Shown>>;
fn lock(told: &Told) -> MutexGuard<'_, Shown> {
    told.lock().unwrap_or_else(|e| e.into_inner())
}

/// The window's side of the player.
pub struct Music {
    /// The player's thread, once something has been played.
    player: Option<Sender<Command>>,
    list: Vec<PathBuf>,
    shuffle: bool,
    volume: f32,
    told: Told,
}
impl Default for Music {
    fn default() -> Self {
        Self {
            player: None,
            list: vec![],
            shuffle: false,
            volume: 0.7,
            told: Told::default(),
        }
    }
}
impl Music {
    pub fn configure(&mut self, list: &[PathBuf], shuffle: bool, volume: f32) {
        if self.list != list {
            self.list = list.to_vec();
            self.tell(Command::List(self.list.clone()));
        }
        if self.shuffle != shuffle {
            self.shuffle = shuffle;
            self.tell(Command::Shuffle(shuffle));
        }
        if self.volume != volume {
            self.volume = volume;
            self.tell(Command::Volume(volume));
        }
    }
    fn tell(&self, command: Command) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| p.send(command).is_ok())
    }
    pub fn toggle(&mut self, ctx: &egui::Context) {
        if self.list.is_empty() {
            return;
        }
        let play = !self.playing();
        // The button answers at once; the player corrects it if nothing plays.
        lock(&self.told).playing = play;
        if self.tell(Command::Play(play)) || !play {
            return;
        }
        // The first time (or the player's thread has ended).
        let (sender, commands) = channel();
        let (told, ctx) = (self.told.clone(), ctx.clone());
        let (list, shuffle, volume) = (self.list.clone(), self.shuffle, self.volume);
        let started = std::thread::Builder::new()
            .name("music".into())
            .spawn(move || {
                let _end = Ended(told.clone(), ctx.clone());
                // (An open sound device stays in the thread that opened it.)
                let mut player = Player::new(Output::Device(None), shuffle, volume);
                player.list = list;
                loop {
                    match commands.recv_timeout(player.wait()) {
                        Ok(command) => player.obey(command),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    player.tick(Instant::now());
                    if player.show(&mut lock(&told)) {
                        ctx.request_repaint();
                    }
                }
            });
        match started {
            Ok(_) => {
                self.player = Some(sender);
                self.tell(Command::Play(true));
            }
            Err(e) => {
                let mut told = lock(&self.told);
                told.playing = false;
                told.error = Some(format!("Cannot play music: {e}"));
            }
        }
    }
    pub fn playing(&self) -> bool {
        lock(&self.told).playing
    }
    /// The track being played, or paused.
    pub fn track(&self) -> Option<String> {
        let told = lock(&self.told);
        Some(name(told.track.as_deref()?))
    }
    pub fn take_error(&self) -> Option<String> {
        lock(&self.told).error.take()
    }
}
/// Nothing plays any more when the player's thread ends, however it ends.
struct Ended(Told, egui::Context);
impl Drop for Ended {
    fn drop(&mut self) {
        let mut told = lock(&self.0);
        told.playing = false;
        told.track = None;
        drop(told);
        self.1.request_repaint();
    }
}
fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// Where the sound goes.
enum Output {
    /// The system's sound device and its name, once opened.
    Device(Option<(OutputStream, OutputStreamHandle, Option<String>)>),
    /// Read by a test in the place of a device; `None`: no device.
    #[cfg(test)]
    Test(Option<Arc<Mutex<Vec<rodio::queue::SourcesQueueOutput<f32>>>>>),
}
/// The name of the device the system plays through now.
fn device_name() -> Option<String> {
    rodio::cpal::default_host()
        .default_output_device()?
        .name()
        .ok()
}
impl Output {
    fn sink(&mut self) -> Result<Sink> {
        match self {
            Self::Device(open) => {
                if open.is_none() {
                    let name = device_name();
                    let (stream, handle) =
                        OutputStream::try_default().context("No sound device to play through")?;
                    *open = Some((stream, handle, name));
                }
                let (_, handle, _) = open.as_ref().context("No sound device to play through")?;
                Ok(Sink::try_new(handle)?)
            }
            #[cfg(test)]
            Self::Test(ends) => {
                let ends = ends.as_ref().context("No sound device to play through")?;
                let (sink, end) = Sink::new_idle();
                ends.lock().unwrap().push(end);
                Ok(sink)
            }
        }
    }
    /// Opened anew for what is played next.
    fn close(&mut self) {
        match self {
            Self::Device(open) => *open = None,
            #[cfg(test)]
            Self::Test(_) => {}
        }
    }
    /// The system plays through another device than when this one was opened.
    fn moved(&self) -> bool {
        match self {
            Self::Device(Some((_, _, name))) => {
                let now = device_name();
                now.is_some() && now != *name
            }
            Self::Device(None) => false,
            #[cfg(test)]
            Self::Test(_) => false,
        }
    }
}

/// How a track gets on.
struct Going {
    at: Duration,
    /// When it last moved.
    moved: Instant,
    since: Instant,
}
struct Player {
    output: Output,
    sink: Option<Sink>,
    list: Vec<PathBuf>,
    index: usize,
    /// Random order: what has not been played yet of this round.
    left: Vec<usize>,
    shuffle: bool,
    volume: f32,
    playing: bool,
    error: Option<String>,
    /// Tracks already told of as not playable.
    told: HashSet<PathBuf>,
    going: Option<Going>,
    /// Where in the track the sink began (it counts from there).
    began: Duration,
    /// Paused, with the device closed: where the track goes on.
    parked: Option<Duration>,
    paused: Option<Instant>,
    /// Times in a row that the track stood still.
    stalls: u32,
    looked: Option<Instant>,
}
impl Player {
    fn new(output: Output, shuffle: bool, volume: f32) -> Self {
        Self {
            output,
            sink: None,
            list: vec![],
            index: 0,
            left: vec![],
            shuffle,
            volume,
            playing: false,
            error: None,
            told: HashSet::new(),
            going: None,
            began: Duration::ZERO,
            parked: None,
            paused: None,
            stalls: 0,
            looked: None,
        }
    }
    /// How long to wait for a command: a paused player has nothing else to do.
    fn wait(&self) -> Duration {
        if self.playing {
            TICK
        } else if self.paused.is_some() {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(3600)
        }
    }
    fn obey(&mut self, command: Command) {
        match command {
            Command::List(list) => self.set_list(list),
            Command::Shuffle(shuffle) => {
                self.shuffle = shuffle;
                self.left.clear();
            }
            Command::Volume(volume) => {
                self.volume = volume;
                if let Some(s) = &self.sink {
                    s.set_volume(volume);
                }
            }
            Command::Play(true) => {
                self.going = None;
                self.paused = None;
                self.stalls = 0;
                self.playing = true;
                if let Some(s) = &self.sink {
                    s.play();
                } else if let Some(at) = self.parked.take() {
                    self.go_on(at);
                } else {
                    if self.shuffle {
                        self.index = self.random();
                    }
                    self.start();
                }
            }
            Command::Play(false) => {
                if let Some(s) = &self.sink {
                    s.pause();
                    self.paused = Some(Instant::now());
                }
                self.playing = false;
            }
        }
    }
    /// The track being played goes on if it is still in the list.
    fn set_list(&mut self, list: Vec<PathBuf>) {
        let current = self.list.get(self.index).cloned();
        self.list = list;
        self.left.clear();
        let place = match &current {
            Some(c) if self.list.get(self.index) == Some(c) => Some(self.index),
            Some(c) => self.list.iter().position(|p| p == c),
            None => None,
        };
        if let Some(place) = place {
            self.index = place;
            return;
        }
        // Taken away: the one that came to its place.
        let on = self.sink.take().is_some() && self.playing;
        self.parked = None;
        if self.index >= self.list.len() {
            self.index = 0;
        }
        if on {
            self.start();
        }
    }
    /// Any track, each once before one comes again.
    fn random(&mut self) -> usize {
        self.left.retain(|i| *i < self.list.len());
        if self.left.is_empty() {
            self.left = (0..self.list.len()).collect();
            self.left.shuffle(&mut rand::thread_rng());
            // Not the same one twice in a row.
            if self.left.last() == Some(&self.index) {
                let last = self.left.len() - 1;
                self.left.swap(0, last);
            }
        }
        self.left.pop().unwrap_or(0)
    }
    fn next(&mut self) {
        self.index = if self.shuffle {
            self.random()
        } else {
            (self.index + 1) % self.list.len().max(1)
        };
    }
    /// Plays the track of `index`, or the first one after it that can be played.
    fn start(&mut self) {
        self.sink = None;
        self.going = None;
        if self.list.is_empty() {
            self.output.close();
            self.playing = false;
            return;
        }
        let sink = match self.output.sink() {
            Ok(sink) => sink,
            Err(e) => return self.give_up(format!("{e:#}")),
        };
        // (Twice: a round of the random order may end on the way.)
        for _ in 0..self.list.len() * 2 {
            let path = self.list[self.index].clone();
            match self.load(&sink, &path, Duration::ZERO) {
                Ok(()) => {
                    self.sink = Some(sink);
                    self.began = Duration::ZERO;
                    self.playing = true;
                    return;
                }
                Err(e) => self.skipped(&path, &format!("{e:#}")),
            }
            self.next();
        }
        drop(sink);
        self.give_up("None of the music tracks can be played".into());
    }
    fn load(&self, sink: &Sink, path: &Path, from: Duration) -> Result<()> {
        sink.set_volume(self.volume);
        // (A damaged file can make a decoder panic.)
        let add = std::panic::AssertUnwindSafe(|| {
            let open = || -> Result<_> {
                let mut file = BufReader::new(File::open(crate::model::long_path(path))?);
                // The library is not told the length, which moving in FLAC and
                // Ogg needs (in Ogg it panics without).
                let moves = !matches!(
                    file.fill_buf()?,
                    [b'f', b'L', b'a', b'C', ..] | [b'O', b'g', b'g', b'S', ..]
                );
                Ok((Decoder::new(file)?, moves))
            };
            let (mut decoder, moves) = open()?;
            if !from.is_zero() && !(moves && decoder.try_seek(from).is_ok()) {
                decoder = open()?.0;
                // Read up to there. (Not with `skip_duration`: it ends at the
                // empty first block of an Ogg track.)
                let blocks = from.as_secs_f64() * f64::from(decoder.sample_rate());
                let samples = blocks as usize * usize::from(decoder.channels());
                decoder.by_ref().take(samples).for_each(drop);
            }
            sink.append(decoder);
            Ok(())
        });
        std::panic::catch_unwind(add).unwrap_or_else(|_| bail!("the file is damaged"))
    }
    /// Tells of a track passed over, once.
    fn skipped(&mut self, path: &Path, why: &str) {
        if self.told.insert(path.to_owned()) {
            self.error = Some(format!("Cannot play {}: {why}", name(path)));
        }
    }
    fn give_up(&mut self, why: String) {
        self.sink = None;
        self.output.close();
        self.playing = false;
        self.error = Some(why);
    }
    fn tick(&mut self, now: Instant) {
        if !self.playing {
            if self.paused.is_some_and(|t| now >= t + KEPT_OPEN) {
                self.paused = None;
                self.parked = self.sink.take().map(|s| self.began + s.get_pos());
                self.output.close();
            }
            return;
        }
        let Some(sink) = &self.sink else {
            self.playing = false;
            return;
        };
        if sink.empty() {
            self.stalls = 0;
            self.next();
            return self.start();
        }
        let at = self.began + sink.get_pos();
        match &mut self.going {
            Some(g) if g.at != at => {
                (g.at, g.moved) = (at, now);
                if now.duration_since(g.since) >= SETTLED {
                    self.stalls = 0;
                }
            }
            Some(g) if now.duration_since(g.moved) >= STALLED => return self.stalled(at),
            Some(_) => {}
            None => {
                self.going = Some(Going {
                    at,
                    moved: now,
                    since: now,
                })
            }
        }
        if self
            .looked
            .is_none_or(|t| now.duration_since(t) >= DEVICE_LOOK)
        {
            self.looked = Some(now);
            if self.output.moved() {
                self.go_on(at);
            }
        }
    }
    /// The same track from `at` through the device the system has now.
    fn go_on(&mut self, at: Duration) {
        self.sink = None;
        self.going = None;
        self.output.close();
        let sink = match self.output.sink() {
            Ok(sink) => sink,
            Err(e) => return self.give_up(format!("{e:#}")),
        };
        let path = self.list[self.index].clone();
        match self.load(&sink, &path, at) {
            Ok(()) => (self.sink, self.began) = (Some(sink), at),
            Err(e) => {
                self.skipped(&path, &format!("{e:#}"));
                self.next();
                self.start();
            }
        }
    }
    fn stalled(&mut self, at: Duration) {
        self.stalls += 1;
        match self.stalls {
            // The device was taken away: on through another.
            1 => self.go_on(at),
            // The track itself stops the sound.
            2 => {
                let path = self.list[self.index].clone();
                self.skipped(&path, "the sound stopped");
                self.output.close();
                self.next();
                self.start();
            }
            _ => self.give_up("The music stopped: the sound device does not play".into()),
        }
    }
    /// Puts what has changed into `told`; true if something had.
    fn show(&mut self, told: &mut Shown) -> bool {
        let on = self.sink.is_some() || self.parked.is_some();
        let track = on.then(|| self.list.get(self.index).cloned()).flatten();
        let mut changed = false;
        if told.playing != self.playing {
            told.playing = self.playing;
            changed = true;
        }
        if told.track != track {
            told.track = track;
            changed = true;
        }
        if let Some(e) = self.error.take() {
            told.error = Some(e);
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type Ends = Arc<Mutex<Vec<rodio::queue::SourcesQueueOutput<f32>>>>;
    const RATE: u32 = 8000;
    /// One second of sound whose samples grow, all above `level` / 10.
    fn track(folder: &Path, level: u32) -> PathBuf {
        let path = folder.join(format!("{level}.wav"));
        let mut data = Vec::new();
        for i in 0..RATE {
            let v = level as f32 / 10. + 0.08 * i as f32 / RATE as f32;
            data.extend(((v * 32767.) as i16).to_le_bytes());
        }
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend(RATE.to_le_bytes());
        wav.extend((RATE * 2).to_le_bytes());
        wav.extend(b"\x02\0\x10\0data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        std::fs::write(&path, wav).unwrap();
        path
    }
    fn player(list: Vec<PathBuf>) -> (Player, Ends) {
        let ends = Ends::default();
        let mut p = Player::new(Output::Test(Some(ends.clone())), false, 1.);
        p.list = list;
        (p, ends)
    }
    /// Listens for `ms`; the track heard at the end, and how far it was (0–1).
    fn hear(ends: &Ends, ms: u32) -> (u32, f32) {
        let mut ends = ends.lock().unwrap();
        let end = ends.last_mut().unwrap();
        let mut heard = 0.;
        for _ in 0..RATE * ms / 1000 {
            heard = end.next().unwrap();
        }
        let level = (heard * 10. + 0.01).floor();
        (level as u32, (heard - level / 10.) / 0.08)
    }
    fn to_the_end(p: &mut Player, ends: &Ends) {
        for _ in 0..200 {
            if p.sink.as_ref().unwrap().empty() {
                return p.tick(Instant::now());
            }
            hear(ends, 20);
        }
        panic!("the track does not end");
    }

    #[test]
    fn every_format_named_in_settings_is_heard() {
        let d = tempfile::tempdir().unwrap();
        let tones = include_str!("../tests/fixtures/tones.txt").replace("\r\n", "\n");
        let mut found = 0;
        for part in tones.split("\n\n").skip(1) {
            let (format, hex) = part.split_once('\n').unwrap();
            let hex: Vec<u8> = hex.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
            let digit = |b: u8| (b as char).to_digit(16).unwrap() as u8;
            let data: Vec<u8> = hex
                .chunks(2)
                .map(|b| digit(b[0]) * 16 + digit(b[1]))
                .collect();
            let path = d.path().join(format!("tone.{format}"));
            std::fs::write(&path, data).unwrap();
            // (An MP3 has some silence added to it.)
            let mut whole = None;
            for from in [0., 0.15] {
                let (p, ends) = player(vec![]);
                let (sink, end) = Sink::new_idle();
                ends.lock().unwrap().push(end);
                p.load(&sink, &path, Duration::from_secs_f32(from)).unwrap();
                let mut loudest = 0f32;
                let mut heard = 0;
                while !sink.empty() {
                    let mut ends = ends.lock().unwrap();
                    loudest = loudest.max(ends[0].next().unwrap().abs());
                    heard += 1;
                }
                let seconds = heard as f32 / RATE as f32;
                assert!(loudest > 0.05, "{format}: {loudest}");
                assert!((0.14..0.6).contains(&seconds), "{format}: {seconds} s");
                let whole = *whole.get_or_insert(seconds);
                let left = whole - from;
                assert!(
                    (seconds - left).abs() < 0.1,
                    "{format}: {seconds} s of {whole}"
                );
            }
            found += 1;
        }
        assert_eq!(found, 3);
    }

    #[test]
    fn tracks_that_cannot_be_played_are_passed_over_and_told_of_once() {
        let d = tempfile::tempdir().unwrap();
        let text = d.path().join("text.mp3");
        std::fs::write(&text, "no sound").unwrap();
        let list = vec![
            d.path().join("gone.mp3"),
            track(d.path(), 2),
            text,
            track(d.path(), 4),
        ];
        let (mut p, ends) = player(list);
        p.obey(Command::Play(true));
        assert!(p.playing);
        assert!(p.error.take().unwrap().contains("gone.mp3"));
        assert_eq!(hear(&ends, 100).0, 2);
        to_the_end(&mut p, &ends);
        assert!(p.error.take().unwrap().contains("text.mp3"));
        assert_eq!(hear(&ends, 100).0, 4);
        to_the_end(&mut p, &ends);
        assert_eq!(hear(&ends, 100).0, 2, "from the first again");
        assert_eq!(p.error, None);
        // Nothing to play at all.
        p.obey(Command::List(vec![d.path().join("gone.mp3")]));
        assert!(!p.playing);
        assert!(p.error.take().unwrap().contains("None of the music"));
        p.obey(Command::List(vec![]));
        p.obey(Command::Play(true));
        p.tick(Instant::now());
        assert!(!p.playing);
    }

    #[test]
    fn the_music_goes_on_as_the_list_changes() {
        let d = tempfile::tempdir().unwrap();
        let [a, b, c, e] = [1, 2, 3, 4].map(|n| track(d.path(), n));
        let (mut p, ends) = player(vec![a.clone(), b.clone()]);
        p.index = 1;
        p.obey(Command::Play(true));
        assert_eq!(hear(&ends, 500).0, 2);
        p.obey(Command::List(vec![a, b.clone(), c.clone()]));
        p.obey(Command::List(vec![b, c.clone(), e.clone()]));
        assert_eq!((p.index, ends.lock().unwrap().len()), (0, 1));
        let (heard, far) = hear(&ends, 100);
        assert!(heard == 2 && far > 0.55, "from where it was: {heard} {far}");
        // Taken away itself: the next one.
        p.obey(Command::List(vec![c, e.clone()]));
        assert_eq!(hear(&ends, 100).0, 3);
        // While paused nothing starts by itself.
        p.obey(Command::Play(false));
        p.obey(Command::List(vec![e]));
        assert!(!p.playing && p.sink.is_none());
        p.obey(Command::Play(true));
        assert_eq!(hear(&ends, 100).0, 4);
        p.obey(Command::List(vec![]));
        assert!(!p.playing && p.sink.is_none() && p.error.is_none());
    }

    #[test]
    fn random_order_plays_each_track_once_a_round() {
        let (mut p, _) = player((0..5).map(|n| PathBuf::from(n.to_string())).collect());
        p.shuffle = true;
        let mut last = None;
        for _ in 0..50 {
            let mut round = HashSet::new();
            for _ in 0..5 {
                p.next();
                assert_ne!(last, Some(p.index), "twice in a row");
                last = Some(p.index);
                round.insert(p.index);
            }
            assert_eq!(round.len(), 5);
        }
        p.list.truncate(1);
        p.next();
        p.next();
        assert_eq!(p.index, 0);
    }

    #[test]
    fn music_goes_on_through_another_device_when_its_own_is_gone() {
        let d = tempfile::tempdir().unwrap();
        let (mut p, ends) = player(vec![track(d.path(), 1), track(d.path(), 2)]);
        p.obey(Command::Play(true));
        let t = Instant::now();
        p.tick(t);
        hear(&ends, 500);
        p.tick(t + Duration::from_secs(5));
        assert_eq!(ends.lock().unwrap().len(), 1, "it moves");
        p.tick(t + Duration::from_secs(8));
        assert_eq!(ends.lock().unwrap().len(), 1, "a short stop");
        p.tick(t + Duration::from_secs(10));
        assert_eq!(ends.lock().unwrap().len(), 2, "opened anew");
        let (heard, far) = hear(&ends, 100);
        assert!(heard == 1 && far > 0.5, "from where it was: {heard} {far}");
        // It stands still again: the next track; then the end.
        p.tick(t + Duration::from_secs(11));
        p.tick(t + Duration::from_secs(16));
        assert_eq!(hear(&ends, 100).0, 2);
        assert!(p.error.take().unwrap().contains("1.wav"));
        assert!(p.playing);
        p.tick(t + Duration::from_secs(17));
        p.tick(t + Duration::from_secs(22));
        assert!(!p.playing);
        assert!(p.error.take().unwrap().contains("sound device"));
    }

    #[test]
    fn a_long_pause_lets_go_of_the_device_and_goes_on_from_there() {
        let d = tempfile::tempdir().unwrap();
        let (mut p, ends) = player(vec![track(d.path(), 3)]);
        p.obey(Command::Play(true));
        hear(&ends, 600);
        p.obey(Command::Play(false));
        p.tick(Instant::now() + Duration::from_secs(5));
        assert!(p.sink.is_some());
        p.tick(Instant::now() + Duration::from_secs(20));
        assert!(p.sink.is_none());
        let mut shown = Shown::default();
        assert!(p.show(&mut shown) && shown.track.is_some());
        p.obey(Command::Play(true));
        let (heard, far) = hear(&ends, 100);
        assert!(heard == 3 && far > 0.6, "from where it was: {heard} {far}");
        // And once more.
        p.obey(Command::Play(false));
        p.tick(Instant::now() + Duration::from_secs(20));
        assert!(p.sink.is_none());
        p.obey(Command::Play(true));
        let (heard, farther) = hear(&ends, 100);
        assert!(heard == 3 && farther > far, "{heard} {farther} after {far}");
    }

    #[test]
    fn without_a_sound_device_the_button_goes_back_and_the_reason_is_told() {
        let d = tempfile::tempdir().unwrap();
        let mut p = Player::new(Output::Test(None), false, 1.);
        p.list = vec![track(d.path(), 1)];
        p.obey(Command::Play(true));
        let mut shown = Shown {
            playing: true,
            ..Default::default()
        };
        assert!(p.show(&mut shown));
        assert!(!shown.playing && shown.error.unwrap().contains("No sound device"));
        // The whole player with what this computer has.
        let mut m = Music::default();
        m.configure(&p.list, true, 0.);
        let ctx = egui::Context::default();
        m.toggle(&ctx);
        assert!(m.playing());
        let from = Instant::now();
        while m.track().is_none() && m.playing() {
            assert!(from.elapsed() < Duration::from_secs(60), "nothing is told");
            std::thread::sleep(Duration::from_millis(10));
        }
        if m.track().is_none() {
            assert!(m.take_error().is_some());
        } else {
            m.toggle(&ctx);
            assert!(!m.playing());
        }
    }
    /// Damaged tracks (of the folder `NOIRVIEW_FUZZ_TRACKS`) through the whole
    /// player: it goes on to the next one, whatever they are.
    #[test]
    #[ignore = "random input, by hand"]
    fn damaged_tracks_neither_crash_nor_hang() {
        use rand::{rngs::StdRng, Rng, SeedableRng};
        let Ok(folder) = std::env::var("NOIRVIEW_FUZZ_TRACKS") else {
            return;
        };
        let number = |name, other| {
            let value = std::env::var(name).ok();
            value.and_then(|v| v.parse::<u64>().ok()).unwrap_or(other)
        };
        let end = Instant::now() + Duration::from_secs(number("NOIRVIEW_FUZZ_SECONDS", 20));
        let mut seed = number("NOIRVIEW_FUZZ_SEED", rand::random::<u32>() as u64);
        let mut files: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        let d = tempfile::tempdir().unwrap();
        let good = track(d.path(), 5);
        // Undamaged first: how much of each is heard.
        let (mut rounds, mut played, mut faults) = (0, 0, Vec::new());
        for n in 0.. {
            if n >= files.len() && Instant::now() > end {
                break;
            }
            let mut rng = StdRng::seed_from_u64(seed);
            let from = &files[if n < files.len() {
                n
            } else {
                rng.gen_range(0..files.len())
            }];
            let mut data = std::fs::read(from).unwrap();
            if n >= files.len() {
                for _ in 0..rng.gen_range(1..12) {
                    // Mostly near the start, where the headers are.
                    let near = if rng.gen() { 200 } else { data.len() };
                    let at = rng.gen_range(0..near.min(data.len()).max(1));
                    match rng.gen_range(0..5) {
                        0 => data[at] = rng.gen(),
                        1 => data[at] ^= 1 << rng.gen_range(0..8),
                        2 => data[at..].iter_mut().take(8).for_each(|b| *b = 0xff),
                        3 => data[at..].iter_mut().take(4).for_each(|b| *b = 0),
                        _ if data.len() > 400 => data.truncate(at.max(100)),
                        _ => {}
                    }
                }
                seed += 1;
            }
            let ext = from.extension().unwrap().to_str().unwrap();
            let path = d.path().join(format!("bad.{ext}"));
            std::fs::write(&path, &data).unwrap();
            let since = Instant::now();
            let (mut p, ends) = player(vec![path.clone(), good.clone()]);
            let run = std::panic::AssertUnwindSafe(|| {
                p.obey(Command::Play(true));
                let mut heard = 0u64;
                while p.index == 0 && !p.sink.as_ref().unwrap().empty() {
                    hear(&ends, 1000);
                    heard += RATE as u64;
                    if since.elapsed() > Duration::from_secs(20) {
                        return Err("does not end");
                    }
                }
                Ok(heard)
            });
            let heard = std::panic::catch_unwind(run).unwrap_or(Err("panicked"));
            if n < files.len() {
                println!("{}: {heard:?} samples {:?}", name(from), p.error);
            }
            match heard {
                Ok(heard) => played += (heard > 0) as u32,
                Err(what) => {
                    let to = std::env::temp_dir().join(format!("noirview-track-{seed}.{ext}"));
                    std::fs::copy(&path, &to).unwrap();
                    faults.push(format!("{what}: {}", to.display()));
                }
            }
            rounds += 1;
        }
        println!("{rounds} tracks, {played} heard, {} faults", faults.len());
        assert!(faults.is_empty(), "{faults:#?}");
    }
}
