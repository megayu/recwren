//! Draws the key bar, click ripples and the minimized-window note into the NV12 video frames.
//!
//! Direct2D draws text into small BGRA layers; a pixel shader converts them to BT.709 limited-range
//! YCbCr and blends them into the luma and chroma planes of the frame, so no full-frame BGRA copy is
//! needed.

use std::collections::VecDeque;
use std::time::Instant;

use recwren_core::geometry::{Rect, Size};
use recwren_core::hotkey::Hotkey;
use recwren_core::keycaps::{Input, Keycaps, Shown};
use recwren_core::overlay_layout::{cap_height, first_fitting, place};
use recwren_core::settings::{Anchor, KeySize, Theme};
use windows::Foundation::Numerics::Vector2;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM,
};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::core::{Error, Interface, PCSTR, Result, s, w};

use super::d3d::Gpu;
use super::input::{Button, Event};
use super::video;

const HLSL: &str = r"
Texture2D layer : register(t0);
SamplerState smooth : register(s0);
cbuffer Draw : register(b0) {
    float4 rect;
    float4 ring;
    float4 color;
    float4 mode;
};
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    float2 p = float2(id & 1, id >> 1);
    V v;
    v.pos = float4(lerp(rect.x, rect.z, p.x), lerp(rect.y, rect.w, p.y), 0, 1);
    v.uv = p;
    return v;
}
float4 source(V v) {
    if (mode.x > 0.5) {
        float r = length(v.uv * 2 - 1);
        return color * saturate((ring.y - abs(r - ring.x)) / ring.z + 0.5);
    }
    return layer.Sample(smooth, v.uv);
}
float4 luma(V v) : SV_Target {
    float4 c = source(v);
    return float4(dot(c.rgb, float3(0.1826, 0.6142, 0.0620)) + 0.0627 * c.a, 0, 0, c.a);
}
float4 chroma(V v) : SV_Target {
    float4 c = source(v);
    return float4(dot(c.rgb, float3(-0.1006, -0.3386, 0.4392)) + 0.502 * c.a,
                  dot(c.rgb, float3(0.4392, -0.3989, -0.0403)) + 0.502 * c.a, 0, c.a);
}
";

pub struct Shaders {
    vs: Vec<u8>,
    luma: Vec<u8>,
    chroma: Vec<u8>,
}

fn blob(blob: &ID3DBlob) -> Vec<u8> {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }.to_vec()
}

fn compile() -> Option<Shaders> {
    let one = |entry: PCSTR, target: PCSTR| {
        let mut code = None;
        unsafe {
            D3DCompile(
                HLSL.as_ptr() as _,
                HLSL.len(),
                None,
                None,
                None,
                entry,
                target,
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                None,
            )
            .ok()?;
        }
        code.as_ref().map(blob)
    };
    Some(Shaders {
        vs: one(s!("vs"), s!("vs_4_0"))?,
        luma: one(s!("luma"), s!("ps_4_0"))?,
        chroma: one(s!("chroma"), s!("ps_4_0"))?,
    })
}

/// The device-independent part of the overlay. Loading Direct2D, DirectWrite and the system fonts
/// takes over 100 ms, so the recorder prepares it on another thread while recording starts.
pub struct Prepared {
    shaders: Shaders,
    factory: ID2D1Factory,
    write: IDWriteFactory,
}

// SAFETY: a multi-threaded Direct2D factory and a shared DirectWrite factory may be used from any thread.
unsafe impl Send for Prepared {}

pub fn prepare() -> Option<Prepared> {
    let shaders = compile()?;
    unsafe {
        let factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None).ok()?;
        let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let format = text_format(&write, 12.0).ok()?;
        let layout = write.CreateTextLayout(&[u16::from(b'A')], &format, 100.0, 100.0).ok()?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut metrics).ok()?;
        Some(Prepared {
            shaders,
            factory,
            write,
        })
    }
}

/// Keycap text size as a share of the keycap height.
pub const KEY_TEXT: f32 = 0.54;

pub fn text_format(write: &IDWriteFactory, size: f32) -> Result<IDWriteTextFormat> {
    unsafe {
        write.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    rect: [f32; 4],
    ring: [f32; 4],
    color: [f32; 4],
    mode: [f32; 4],
}

/// Render target views of one NV12 frame's planes.
pub struct Planes {
    luma: ID3D11RenderTargetView,
    chroma: ID3D11RenderTargetView,
}

pub fn planes(gpu: &Gpu, frame: &ID3D11Texture2D) -> Result<Planes> {
    let device: ID3D11Device3 = gpu.device.cast()?;
    let view = |format, plane| {
        let desc = D3D11_RENDER_TARGET_VIEW_DESC1 {
            Format: format,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_RENDER_TARGET_VIEW_DESC1_0 {
                Texture2D: D3D11_TEX2D_RTV1 {
                    MipSlice: 0,
                    PlaneSlice: plane,
                },
            },
        };
        let mut view = None;
        unsafe { device.CreateRenderTargetView1(frame, Some(&desc), Some(&mut view))? };
        view.ok_or_else(Error::empty)?.cast::<ID3D11RenderTargetView>()
    };
    Ok(Planes {
        luma: view(DXGI_FORMAT_R8_UNORM, 0)?,
        chroma: view(DXGI_FORMAT_R8G8_UNORM, 1)?,
    })
}

struct Compositor {
    vs: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    constants: ID3D11Buffer,
    lock: ID3D11Multithread,
}

/// One quad to blend: a layer texture, or a procedural ring when `layer` is None.
struct Quad<'a> {
    rect: Rect,
    layer: Option<&'a ID3D11ShaderResourceView>,
    ring: [f32; 4],
    color: [f32; 4],
}

impl Compositor {
    fn new(gpu: &Gpu, shaders: &Shaders) -> Result<Compositor> {
        let d = &gpu.device;
        unsafe {
            let mut vs = None;
            d.CreateVertexShader(&shaders.vs, None, Some(&mut vs))?;
            let mut luma = None;
            d.CreatePixelShader(&shaders.luma, None, Some(&mut luma))?;
            let mut chroma = None;
            d.CreatePixelShader(&shaders.chroma, None, Some(&mut chroma))?;
            let mut sampler = None;
            d.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            d.CreateBlendState(&blend_desc, Some(&mut blend))?;
            let mut raster = None;
            d.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut raster),
            )?;
            let mut constants = None;
            d.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Constants>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
            let none = Error::empty;
            Ok(Compositor {
                vs: vs.ok_or_else(none)?,
                luma: luma.ok_or_else(none)?,
                chroma: chroma.ok_or_else(none)?,
                sampler: sampler.ok_or_else(none)?,
                blend: blend.ok_or_else(none)?,
                raster: raster.ok_or_else(none)?,
                constants: constants.ok_or_else(none)?,
                lock: gpu.context.cast()?,
            })
        }
    }

    fn draw(&self, gpu: &Gpu, planes: &Planes, frame: Size, quads: &[Quad]) {
        if quads.is_empty() {
            return;
        }
        let (w, h) = (frame.width as f32, frame.height as f32);
        let c = &gpu.context;
        unsafe {
            // Media Foundation shares this context from its own threads.
            self.lock.Enter();
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.vs, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.OMSetBlendState(&self.blend, None, u32::MAX);
            c.RSSetState(&self.raster);
            for (view, shader, scale) in [(&planes.luma, &self.luma, 1.0), (&planes.chroma, &self.chroma, 0.5)] {
                c.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
                c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: (w * scale).floor(),
                    Height: (h * scale).floor(),
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                c.PSSetShader(shader, None);
                for quad in quads {
                    let r = quad.rect;
                    let constants = Constants {
                        rect: [
                            r.left as f32 / w * 2.0 - 1.0,
                            1.0 - r.top as f32 / h * 2.0,
                            r.right as f32 / w * 2.0 - 1.0,
                            1.0 - r.bottom as f32 / h * 2.0,
                        ],
                        ring: quad.ring,
                        color: quad.color,
                        mode: [if quad.layer.is_some() { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0],
                    };
                    c.UpdateSubresource(&self.constants, 0, None, &constants as *const _ as _, 0, 0);
                    c.PSSetShaderResources(0, Some(&[quad.layer.cloned()]));
                    c.Draw(4, 0);
                }
            }
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None]));
            self.lock.Leave();
        }
    }
}

/// A BGRA texture Direct2D draws into and the compositor samples.
struct Layer {
    view: ID3D11ShaderResourceView,
    target: ID2D1RenderTarget,
}

impl Layer {
    fn new(gpu: &Gpu, factory: &ID2D1Factory, size: Size) -> Result<Layer> {
        let texture = video::texture(
            gpu,
            size,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
        )?;
        let surface: IDXGISurface = texture.cast()?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        unsafe {
            let target = factory.CreateDxgiSurfaceRenderTarget(&surface, &props)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let mut view = None;
            gpu.device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
            Ok(Layer {
                view: view.ok_or_else(Error::empty)?,
                target,
            })
        }
    }
}

pub fn rgba(c: [f32; 3], a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a,
    }
}

fn rgb(c: u32) -> [f32; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8].map(|v| f32::from(v) / 255.0)
}

/// Keycap background, its opacity and the text colour.
fn colors(options: &Options) -> ([f32; 3], f32, [f32; 3]) {
    match options.theme {
        Theme::Dark => ([0.08, 0.08, 0.08], 0.72, [1.0, 1.0, 1.0]),
        Theme::Light => ([0.97, 0.97, 0.97], 0.9, [0.1, 0.1, 0.1]),
        Theme::Yellow => ([1.0, 0.84, 0.0], 0.92, [0.1, 0.1, 0.1]),
        Theme::Custom => (rgb(options.bg), options.opacity as f32 / 100.0, rgb(options.fg)),
    }
}

#[derive(Clone)]
pub struct Options {
    pub keys: bool,
    pub clicks: bool,
    pub anchor: Anchor,
    pub margin_pct: u32,
    pub size: KeySize,
    pub theme: Theme,
    /// 0xRRGGBB colours and opacity in percent for `Theme::Custom`.
    pub bg: u32,
    pub fg: u32,
    pub opacity: u32,
    pub max: u32,
    pub linger_ms: u32,
    /// Hotkeys never appear in the key bar.
    pub hotkeys: Vec<Hotkey>,
    pub minimized_text: String,
}

pub const RIPPLE_MS: u64 = 300;

/// A click ring `progress` (0 to 1) into its life, for keycaps `cap` pixels high: radius, stroke width,
/// colour and opacity. Shared with the settings preview.
pub fn ripple(progress: f32, cap: f32, button: Button) -> (f32, f32, [f32; 3], f32) {
    let color = match button {
        Button::Left => [0.15, 0.55, 1.0],
        Button::Right => [1.0, 0.55, 0.1],
        Button::Middle => [0.2, 0.8, 0.3],
    };
    (
        cap * 0.45 * (0.4 + 0.6 * progress),
        (cap / 18.0).max(2.0),
        color,
        0.8 * (1.0 - progress),
    )
}
const RIPPLE_LIMIT: usize = 16;

struct Ripple {
    x: f32,
    y: f32,
    button: Button,
    at: u64,
}

pub struct Overlay {
    options: Options,
    frame: Size,
    cap: i32,
    margin: i32,
    start: Instant,
    keycaps: Keycaps,
    ripples: VecDeque<Ripple>,
    compositor: Compositor,
    factory: ID2D1Factory,
    write: IDWriteFactory,
    format: IDWriteTextFormat,
    bar: Layer,
    bar_top: i32,
    drawn: Vec<Shown>,
    note: Option<Layer>,
}

impl Overlay {
    /// `start` is when the first frame was recorded; key and click times are measured from it.
    pub fn new(gpu: &Gpu, prepared: Prepared, options: Options, frame: Size, start: Instant) -> Result<Overlay> {
        let cap = cap_height(options.size, frame);
        let Prepared {
            shaders,
            factory,
            write,
        } = prepared;
        let format = text_format(&write, cap as f32 * KEY_TEXT)?;
        let bar = Layer::new(gpu, &factory, Size::new(frame.width, cap as u32))?;
        Ok(Overlay {
            keycaps: Keycaps::new(&options.hotkeys, options.max, options.linger_ms),
            margin: frame.height as i32 * options.margin_pct as i32 / 100,
            options,
            frame,
            cap,
            start,
            ripples: VecDeque::new(),
            compositor: Compositor::new(gpu, &shaders)?,
            factory,
            write,
            format,
            bar,
            bar_top: 0,
            drawn: Vec::new(),
            note: None,
        })
    }

    fn ms(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.start).as_millis() as u64
    }

    /// `map` turns a desktop point into a frame point, or None when it is outside the recording.
    pub fn event(&mut self, event: Event, map: impl Fn(i32, i32) -> Option<(f32, f32)>) {
        match event {
            Event::Key { vk, down, at } if self.options.keys => {
                let input = if down { Input::Down(vk) } else { Input::Up(vk) };
                self.keycaps.input(input, self.ms(at));
            }
            Event::Click { button, x, y, at } if self.options.clicks => {
                if let Some((x, y)) = map(x, y) {
                    let at = self.ms(at);
                    self.ripples.push_back(Ripple { x, y, button, at });
                    if self.ripples.len() > RIPPLE_LIMIT {
                        self.ripples.pop_front();
                    }
                }
            }
            _ => {}
        }
    }

    pub fn draw(&mut self, gpu: &Gpu, planes: &Planes, now: Instant, blank: bool) -> Result<()> {
        let now = self.ms(now);
        if blank && self.note.is_none() {
            self.note = Some(self.paint_note(gpu)?);
        }
        let shown = self.keycaps.shown(now);
        if shown != self.drawn {
            self.paint_bar(&shown)?;
            self.drawn = shown;
        }
        self.ripples.retain(|r| now < r.at + RIPPLE_MS);
        let (fw, fh, cap) = (self.frame.width as i32, self.frame.height as i32, self.cap);
        let mut quads = Vec::new();
        if let Some(note) = self.note.as_ref().filter(|_| blank) {
            let top = (fh - cap * 2) / 2;
            quads.push(Quad {
                rect: Rect::new(0, top, fw, top + cap * 2),
                layer: Some(&note.view),
                ring: [0.0; 4],
                color: [0.0; 4],
            });
        }
        for r in &self.ripples {
            let (radius, stroke, c, a) = ripple((now - r.at) as f32 / RIPPLE_MS as f32, cap as f32, r.button);
            let half = ripple(1.0, cap as f32, r.button).0 + 2.0;
            quads.push(Quad {
                rect: Rect::new(
                    (r.x - half) as i32,
                    (r.y - half) as i32,
                    (r.x + half).ceil() as i32,
                    (r.y + half).ceil() as i32,
                ),
                layer: None,
                ring: [radius / half, stroke / 2.0 / half, 1.0 / half, 0.0],
                color: [c[0] * a, c[1] * a, c[2] * a, a],
            });
        }
        if !self.drawn.is_empty() {
            quads.push(Quad {
                rect: Rect::new(0, self.bar_top, fw, self.bar_top + cap),
                layer: Some(&self.bar.view),
                ring: [0.0; 4],
                color: [0.0; 4],
            });
        }
        self.compositor.draw(gpu, planes, self.frame, &quads);
        Ok(())
    }

    fn paint_bar(&mut self, shown: &[Shown]) -> Result<()> {
        let target = &self.bar.target;
        unsafe {
            self.compositor.lock.Enter();
            target.BeginDraw();
            target.Clear(Some(&rgba([0.0; 3], 0.0)));
            let keys = Keys {
                write: &self.write,
                format: &self.format,
                options: &self.options,
                frame: self.frame,
                cap: self.cap,
                margin: self.margin,
            };
            let top = paint_keycaps(target, &keys, shown, false);
            let ended = target.EndDraw(None, None);
            self.compositor.lock.Leave();
            self.bar_top = top?;
            ended
        }
    }

    fn paint_note(&self, gpu: &Gpu) -> Result<Layer> {
        let size = Size::new(self.frame.width, self.cap as u32 * 2);
        let layer = Layer::new(gpu, &self.factory, size)?;
        let text: Vec<u16> = self.options.minimized_text.encode_utf16().collect();
        unsafe {
            let layout = self
                .write
                .CreateTextLayout(&text, &self.format, size.width as f32, size.height as f32)?;
            layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            self.compositor.lock.Enter();
            layer.target.BeginDraw();
            layer.target.Clear(Some(&rgba([0.0; 3], 0.0)));
            if let Ok(brush) = layer.target.CreateSolidColorBrush(&rgba([0.85; 3], 1.0), None) {
                layer
                    .target
                    .DrawTextLayout(Vector2::default(), &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
            let ended = layer.target.EndDraw(None, None);
            self.compositor.lock.Leave();
            ended?;
        }
        Ok(layer)
    }
}

/// What the key bar needs to lay out its keycaps; shared with the settings preview.
pub struct Keys<'a> {
    pub write: &'a IDWriteFactory,
    pub format: &'a IDWriteTextFormat,
    pub options: &'a Options,
    pub frame: Size,
    pub cap: i32,
    pub margin: i32,
}

/// Draws the keycaps between BeginDraw and EndDraw and returns the top of the row in the frame. The
/// row is drawn at that top when `in_frame`, otherwise at 0 into a layer one keycap high.
pub fn paint_keycaps(target: &ID2D1RenderTarget, keys: &Keys, shown: &[Shown], in_frame: bool) -> Result<i32> {
    let cap = keys.cap;
    let (gap, pad) = (cap / 5, cap * 3 / 10);
    let size = cap as f32 * KEY_TEXT;
    let mut caps = Vec::with_capacity(shown.len());
    for s in shown {
        let mut runs = Vec::new();
        for part in split_arrows(&s.text) {
            runs.push(match part {
                Part::Text(text) => unsafe {
                    let text: Vec<u16> = text.encode_utf16().collect();
                    let layout = keys.write.CreateTextLayout(&text, keys.format, 10_000.0, cap as f32)?;
                    let mut metrics = DWRITE_TEXT_METRICS::default();
                    layout.GetMetrics(&mut metrics)?;
                    Run::Text(layout, metrics)
                },
                Part::Arrow(dir) => Run::Arrow(dir),
            });
        }
        let advance: f32 = runs.iter().map(|r| r.width(size)).sum();
        let width = (advance.ceil() as i32 + 2 * pad).max(cap);
        caps.push((runs, advance, width));
    }
    let widths: Vec<i32> = caps.iter().map(|c| c.2).collect();
    let first = first_fitting(&widths, gap, keys.frame.width as i32 - 2 * keys.margin);
    let caps = &caps[first..];
    let row = caps.iter().map(|c| c.2).sum::<i32>() + gap * (caps.len() as i32 - 1).max(0);
    let (mut x, top) = place(
        keys.options.anchor,
        keys.frame,
        Size::new(row.max(0) as u32, cap as u32),
        keys.margin,
    );
    let y = if in_frame { top as f32 } else { 0.0 };
    let (back, back_alpha, fore) = colors(keys.options);
    let stroke = (cap as f32 / 20.0).max(1.0);
    unsafe {
        let factory = target.GetFactory()?;
        let brush = target.CreateSolidColorBrush(&rgba(back, 1.0), None)?;
        for ((runs, advance, width), s) in caps.iter().zip(&shown[first..]) {
            let (left, right) = (x as f32, (x + width) as f32);
            let shape = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top: y,
                    right,
                    bottom: y + cap as f32,
                },
                radiusX: cap as f32 * 0.18,
                radiusY: cap as f32 * 0.18,
            };
            brush.SetColor(&rgba(back, back_alpha * s.alpha));
            target.FillRoundedRectangle(&shape, &brush);
            if s.held {
                let inset = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: left + stroke / 2.0,
                        top: y + stroke / 2.0,
                        right: right - stroke / 2.0,
                        bottom: y + cap as f32 - stroke / 2.0,
                    },
                    ..shape
                };
                brush.SetColor(&rgba(fore, 0.6 * s.alpha));
                target.DrawRoundedRectangle(&inset, &brush, stroke, None);
            }
            brush.SetColor(&rgba(fore, s.alpha));
            let mut at = left + (*width as f32 - advance) / 2.0;
            let middle = y + cap as f32 / 2.0;
            let line = runs.iter().find_map(|r| match r {
                Run::Text(_, metrics) => Some(metrics.height),
                Run::Arrow(_) => None,
            });
            // Next to text an arrow sits on the math axis like `+`, 0.128 em below the line box
            // centre in Segoe UI Bold.
            let (top, axis) = match line {
                Some(height) => (middle - height / 2.0, middle + size * 0.128),
                None => (y, middle),
            };
            for run in runs {
                match run {
                    Run::Text(layout, ..) => {
                        let origin = Vector2 { x: at, y: top };
                        target.DrawTextLayout(origin, layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                    Run::Arrow(dir) => {
                        let centre = (at + run.width(size) / 2.0, axis);
                        target.FillGeometry(&arrow(&factory, centre, size, *dir)?, &brush, None);
                    }
                }
                at += run.width(size);
            }
            x += width + gap;
        }
    }
    Ok(top)
}

enum Part<'a> {
    Text(&'a str),
    /// Unit direction in frame coordinates (y down).
    Arrow((f32, f32)),
}

/// Splits a keycap label into text and arrows. Font arrows are much thinner than bold text, so
/// arrows are drawn as shapes instead.
fn split_arrows(text: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let dir = match c {
            '←' => (-1.0, 0.0),
            '→' => (1.0, 0.0),
            '↑' => (0.0, -1.0),
            '↓' => (0.0, 1.0),
            _ => continue,
        };
        if start < i {
            parts.push(Part::Text(&text[start..i]));
        }
        parts.push(Part::Arrow(dir));
        start = i + c.len_utf8();
    }
    if start < text.len() {
        parts.push(Part::Text(&text[start..]));
    }
    parts
}

enum Run {
    Text(IDWriteTextLayout, DWRITE_TEXT_METRICS),
    Arrow((f32, f32)),
}

impl Run {
    fn width(&self, size: f32) -> f32 {
        match self {
            Run::Text(_, metrics) => metrics.widthIncludingTrailingWhitespace,
            Run::Arrow(_) => size * 0.82,
        }
    }
}

/// A filled arrow centred on `centre`, with a stem as thick as the bold text of `size`.
fn arrow(factory: &ID2D1Factory, centre: (f32, f32), size: f32, (ux, uy): (f32, f32)) -> Result<ID2D1PathGeometry> {
    let (length, stem, head_width, head_length) = (size * 0.78, size * 0.15, size * 0.3, size * 0.34);
    let (px, py) = (-uy, ux);
    let at = |along: f32, across: f32| Vector2 {
        x: centre.0 + ux * along + px * across,
        y: centre.1 + uy * along + py * across,
    };
    let (tail, base) = (-length / 2.0, length / 2.0 - head_length);
    let points = [
        at(tail, -stem / 2.0),
        at(base, -stem / 2.0),
        at(base, -head_width),
        at(length / 2.0, 0.0),
        at(base, head_width),
        at(base, stem / 2.0),
        at(tail, stem / 2.0),
    ];
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.BeginFigure(points[0], D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLines(&points[1..]);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(path)
    }
}
