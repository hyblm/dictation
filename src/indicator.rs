use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::{calloop::EventLoop, calloop_wayland_source::WaylandSource},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm, wl_surface},
};

use crate::session::State;

const WIDTH: u32 = 152;
const HEIGHT: u32 = 36;
const BARS: usize = 19;
const TICK: Duration = Duration::from_millis(50);

/// A display-only worker, independent of capture, model loading and inference.
/// Closing or losing the display never ends a recording.
pub struct Indicator {
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Indicator {
    pub fn open(state: Arc<State>) -> Self {
        let shutdown = Arc::new(AtomicBool::new(false));
        let done = shutdown.clone();
        let worker = thread::Builder::new().name("dictation-indicator".into()).spawn(move || {
            if let Err(error) = run(state, done) {
                eprintln!("Dictation indicator unavailable: {error}. Shortcut control is still active.");
            }
        });
        let worker = match worker {
            Ok(worker) => Some(worker),
            Err(error) => {
                eprintln!("Could not start dictation indicator: {error}");
                None
            }
        };
        Self { shutdown, worker }
    }
}

impl Drop for Indicator {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(state: Arc<State>, shutdown: Arc<AtomicBool>) -> Result<usize, Box<dyn Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh)?;
    let shell = LayerShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let surface = compositor.create_surface(&qh);

    // Empty input region + no keyboard interactivity: this surface cannot steal
    // focus or intercept a click, even within the visible capsule.
    let region = Region::new(&compositor)?;
    surface.set_input_region(Some(region.wl_region()));
    let layer = shell.create_layer_surface(&qh, surface, Layer::Overlay, Some("dictation"), None);
    layer.set_anchor(Anchor::BOTTOM);
    layer.set_margin(0, 0, 28, 0);
    layer.set_size(WIDTH, HEIGHT);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.commit();

    let pool = SlotPool::new((WIDTH * HEIGHT * 4) as usize, &shm)?;
    let mut overlay = Overlay {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        width: WIDTH,
        height: HEIGHT,
        scale: 1,
        frame_ready: false,
        closed: false,
        levels: [0.0; BARS],
        state,
        started: Instant::now(),
    };
    let mut event_loop = EventLoop::<Overlay>::try_new()?;
    WaylandSource::new(connection, queue).insert(event_loop.handle())?;
    let mut last_draw = Instant::now() - TICK;
    let mut frames = 0;
    while !shutdown.load(Ordering::Acquire) && !overlay.closed {
        event_loop.dispatch(TICK, &mut overlay)?;
        if overlay.frame_ready && last_draw.elapsed() >= TICK {
            overlay.draw(&qh)?;
            last_draw = Instant::now();
            frames += 1;
        }
    }
    Ok(frames)
}

struct Overlay {
    registry: RegistryState,
    outputs: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    width: u32,
    height: u32,
    scale: i32,
    frame_ready: bool,
    closed: bool,
    levels: [f32; BARS],
    state: Arc<State>,
    started: Instant,
}

impl Overlay {
    fn draw(&mut self, qh: &QueueHandle<Self>) -> Result<(), Box<dyn Error>> {
        self.levels.rotate_left(1);
        self.levels[BARS - 1] = f32::from_bits(self.state.level.swap(0, Ordering::Relaxed));
        let width = self.width as i32 * self.scale;
        let height = self.height as i32 * self.scale;
        let (buffer, canvas) =
            self.pool
                .create_buffer(width, height, width * 4, wl_shm::Format::Argb8888)?;
        render(
            canvas,
            width as u32,
            height as u32,
            &self.levels,
            self.state
                .is_processing()
                .then(|| self.started.elapsed().as_secs_f32()),
        );
        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(self.scale);
        surface.damage_buffer(0, 0, width, height);
        surface.frame(qh, surface.clone());
        buffer.attach_to(surface)?;
        self.layer.commit();
        self.frame_ready = false;
        Ok(())
    }
}

// The complete renderer: antialiased capsules in an ARGB shared-memory buffer.
// No widgets, font shaping, CSS, image assets or GPU context.
fn render(
    canvas: &mut [u8],
    width: u32,
    height: u32,
    levels: &[f32; BARS],
    processing: Option<f32>,
) {
    let scale_x = width as f32 / WIDTH as f32;
    let scale_y = height as f32 / HEIGHT as f32;
    let center_y = HEIGHT as f32 / 2.0;
    for (index, pixel) in canvas.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index as u32 % width) as f32 + 0.5;
        let y = (index as u32 / width) as f32 + 0.5;
        let distance = capsule_distance(
            x / scale_x - WIDTH as f32 / 2.0,
            y / scale_y - center_y,
            (WIDTH - HEIGHT) as f32 / 2.0,
            0.0,
            center_y - 0.5,
        );
        let alpha = (0.5 - distance * scale_x.min(scale_y)).clamp(0.0, 1.0);
        let border = (distance + 1.25).clamp(0.0, 1.0);
        let channel = |inside: f32, edge: f32| ((inside + (edge - inside) * border) * alpha) as u8;
        let argb = ((alpha * 255.0) as u32) << 24
            | (channel(25.0, 58.0) as u32) << 16
            | (channel(25.0, 58.0) as u32) << 8
            | channel(29.0, 64.0) as u32;
        pixel.copy_from_slice(&argb.to_ne_bytes());
    }
    for (index, level) in levels.iter().enumerate() {
        let half_height = match processing {
            Some(time) => 2.0 + 3.0 * (time * 4.0 - index as f32 * 0.45).sin().powi(2),
            None => 0.5 + 8.0 * (level.max(0.0) * 8.0).sqrt().min(1.0),
        };
        let center = WIDTH as f32 / 2.0 + (index as f32 - (BARS - 1) as f32 / 2.0) * 5.0;
        for py in (7.0 * scale_y) as u32..(29.0 * scale_y).ceil() as u32 {
            for px in ((center - 2.0) * scale_x) as u32..((center + 2.0) * scale_x).ceil() as u32 {
                let distance = capsule_distance(
                    (px as f32 + 0.5) / scale_x - center,
                    (py as f32 + 0.5) / scale_y - center_y,
                    0.0,
                    half_height,
                    1.25,
                );
                let alpha = (0.5 - distance * scale_x.min(scale_y)).clamp(0.0, 1.0);
                let offset = ((py * width + px) * 4) as usize;
                let old = u32::from_ne_bytes(canvas[offset..offset + 4].try_into().unwrap());
                let blend = |shift: u32| {
                    let background = ((old >> shift) & 255_u32) as f32;
                    (background + (245.0 - background) * alpha) as u32
                };
                let color = 0xff000000 | blend(16) << 16 | blend(8) << 8 | blend(0);
                canvas[offset..offset + 4].copy_from_slice(&color.to_ne_bytes());
            }
        }
    }
}

fn capsule_distance(x: f32, y: f32, half_x: f32, half_y: f32, radius: f32) -> f32 {
    let dx = (x.abs() - half_x).max(0.0);
    let dy = (y.abs() - half_y).max(0.0);
    dx.hypot(dy) - radius
}

impl CompositorHandler for Overlay {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        self.scale = factor.max(1);
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_ready = true;
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for Overlay {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        self.width = if configure.new_size.0 == 0 {
            WIDTH
        } else {
            configure.new_size.0
        };
        self.height = if configure.new_size.1 == 0 {
            HEIGHT
        } else {
            configure.new_size.1
        };
        self.frame_ready = true;
    }
}

impl OutputHandler for Overlay {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for Overlay {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}
impl ProvidesRegistryState for Overlay {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}
delegate_compositor!(Overlay);
delegate_layer!(Overlay);
delegate_output!(Overlay);
delegate_registry!(Overlay);
delegate_shm!(Overlay);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_is_transparent_outside_and_audio_changes_the_waveform() {
        let mut quiet = vec![0; (WIDTH * HEIGHT * 4) as usize];
        let mut speech = quiet.clone();
        render(&mut quiet, WIDTH, HEIGHT, &[0.0; BARS], None);
        let audio = std::array::from_fn(|index| (index as f32 * 0.65).sin().abs() * 0.05);
        render(&mut speech, WIDTH, HEIGHT, &audio, None);
        assert_eq!(&quiet[..4], &[0, 0, 0, 0]);
        assert_ne!(quiet, speech);
        for pixel in speech.as_chunks::<4>().0 {
            let color = u32::from_ne_bytes(*pixel);
            let alpha = color >> 24;
            for shift in [0, 8, 16] {
                assert!(
                    (color >> shift) & 255 <= alpha,
                    "ARGB must be premultiplied"
                );
            }
        }
        if let Some(path) = std::env::var_os("DICTATION_INDICATOR_SNAPSHOT") {
            std::fs::write(path, speech).unwrap();
        }
    }

    #[test]
    fn processing_animates_without_microphone_activity_at_multiple_scales() {
        for scale in [1, 2, 3] {
            let mut first = vec![0; (WIDTH * HEIGHT * scale * scale * 4) as usize];
            let mut second = first.clone();
            render(
                &mut first,
                WIDTH * scale,
                HEIGHT * scale,
                &[0.0; BARS],
                Some(0.0),
            );
            render(
                &mut second,
                WIDTH * scale,
                HEIGHT * scale,
                &[0.0; BARS],
                Some(0.3),
            );
            assert_ne!(first, second);
        }
    }

    #[test]
    #[ignore = "requires a Wayland compositor with layer-shell; does not capture audio"]
    fn wayland_indicator_lifecycle() {
        let state = Arc::new(State::default());
        state.level.store(0.03_f32.to_bits(), Ordering::Relaxed);
        let shutdown = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let worker = {
            let state = state.clone();
            let shutdown = shutdown.clone();
            thread::spawn(move || run(state, shutdown).map_err(|error| error.to_string()))
        };
        thread::sleep(Duration::from_millis(500));
        state.begin_processing();
        thread::sleep(Duration::from_millis(500));
        shutdown.store(true, Ordering::Release);
        let frames = worker.join().unwrap().unwrap();
        assert!(
            frames >= 3,
            "the compositor must configure and display the indicator"
        );
        assert!(
            frames <= (started.elapsed().as_millis() / TICK.as_millis()) as usize + 2,
            "the indicator should render at no more than 20 Hz"
        );
    }
}
