//! Puts the picture of a recording together on the graphics card: the screen, the highlights and the mouse pointer,
//! and then converts it to the colors of video.

use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter1;
use windows::core::{Interface, Result};

use crate::cursor::CursorPicture;
use crate::geometry::PixelRect;
use crate::pointer_effects::{Highlights, MAX_RINGS};
use crate::video_format::VideoFormat;

/// The constant buffer of `recording.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Parameters {
    lens: [f32; 4],
    pointer: [f32; 4],
    counts: [u32; 4],
    size: [f32; 4],
    origin: [f32; 4],
    steps: [f32; 4],
    shapes: [[f32; 4]; MAX_RINGS],
    paints: [[f32; 4]; MAX_RINGS],
}

/// How a pixel of the desktop is found in the picture of a turned monitor: `origin + x * across + y * down`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Turn {
    pub origin: (i32, i32),
    pub across: (i32, i32),
    pub down: (i32, i32),
}

impl Turn {
    /// `width` and `height` are those of the monitor on the desktop.
    pub fn new(rotation: DXGI_MODE_ROTATION, width: i32, height: i32) -> Self {
        match rotation {
            DXGI_MODE_ROTATION_ROTATE90 => Self { origin: (0, width - 1), across: (0, -1), down: (1, 0) },
            DXGI_MODE_ROTATION_ROTATE180 => Self { origin: (width - 1, height - 1), across: (-1, 0), down: (0, -1) },
            DXGI_MODE_ROTATION_ROTATE270 => Self { origin: (height - 1, 0), across: (0, 1), down: (-1, 0) },
            _ => Self { origin: (0, 0), across: (1, 0), down: (0, 1) },
        }
    }

    pub fn is_upright(&self) -> bool {
        self.across == (1, 0)
    }

    pub fn at(&self, x: i32, y: i32) -> (i32, i32) {
        (self.origin.0 + x * self.across.0 + y * self.down.0, self.origin.1 + x * self.across.1 + y * self.down.1)
    }
}

/// Unwraps what a successful `Create...` call must have filled in.
fn made<T>(object: Option<T>) -> Result<T> {
    object.ok_or_else(|| windows::Win32::Foundation::E_POINTER.into())
}

pub(crate) fn create_device(adapter: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let kinds: &[(D3D_DRIVER_TYPE, D3D11_CREATE_DEVICE_FLAG)] = if adapter.is_some() {
        &[
            (D3D_DRIVER_TYPE_UNKNOWN, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT),
            (D3D_DRIVER_TYPE_UNKNOWN, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        ]
    } else {
        // Windows' own software renderer.
        &[(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT)]
    };
    let mut result = Err(windows::Win32::Foundation::E_FAIL.into());
    for (kind, flags) in kinds {
        let (mut device, mut context) = (None, None);
        // SAFETY: the outputs are valid, and the adapter may be null for the other driver type.
        result = unsafe {
            D3D11CreateDevice(
                adapter.and_then(|a| a.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter>().ok()).as_ref(),
                *kind,
                HMODULE::default(),
                *flags,
                Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if let (Ok(()), Some(device), Some(context)) = (&result, device, context) {
            let threads: ID3D11Multithread = context.cast()?;
            // SAFETY: plain call. The encoder uses the device on its own threads.
            let _ = unsafe { threads.SetMultithreadProtected(true) };
            return Ok((device, context));
        }
    }
    result.and_then(|()| Err(windows::Win32::Foundation::E_FAIL.into()))
}

fn texture_description(width: i32, height: i32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width as u32,
        Height: height as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        ..Default::default()
    }
}

fn create_texture(device: &ID3D11Device, description: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: the description and the output are valid.
    unsafe { device.CreateTexture2D(description, None, Some(&mut texture))? };
    made(texture)
}

/// A texture the shaders can read and draw into.
struct Canvas {
    texture: ID3D11Texture2D,
    read: ID3D11ShaderResourceView,
    draw: ID3D11RenderTargetView,
}

impl Canvas {
    fn new(device: &ID3D11Device, width: i32, height: i32, format: DXGI_FORMAT) -> Result<Self> {
        let bind = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
        let texture = create_texture(device, &texture_description(width, height, format, bind))?;
        let (mut read, mut draw) = (None, None);
        // SAFETY: the texture was created for both uses, and the outputs are valid.
        unsafe {
            device.CreateShaderResourceView(&texture, None, Some(&mut read))?;
            device.CreateRenderTargetView(&texture, None, Some(&mut draw))?;
        }
        Ok(Self { texture, read: made(read)?, draw: made(draw)? })
    }
}

struct Pointer {
    key: u64,
    size: (i32, i32),
    picture: ID3D11ShaderResourceView,
}

pub(crate) struct Compositor {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Size of the recorded part of the screen, which is also that of both canvases.
    size: (i32, i32),
    format: VideoFormat,
    /// The bare screen; it stays when nothing arrives.
    screen: Canvas,
    composed: Canvas,
    /// The part of `composed` that differs from `screen`.
    drawn: PixelRect,
    screen_changed: bool,
    pointer: Option<Pointer>,
    parameters: ID3D11Buffer,
    vertex_shader: ID3D11VertexShader,
    overlay_shader: ID3D11PixelShader,
    turn_shader: ID3D11PixelShader,
}

impl Compositor {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        size: (i32, i32),
        format: VideoFormat,
    ) -> Result<Self> {
        let (device, context) = (device.clone(), context.clone());
        let screen = Canvas::new(&device, size.0, size.1, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        let composed = Canvas::new(&device, size.0, size.1, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        let (mut parameters, mut vertex, mut sampler, mut rasterizer) = (None, None, None, None);
        // SAFETY: all descriptions and outputs are valid, and the byte code comes from the shader compiler.
        unsafe {
            context.ClearRenderTargetView(&screen.draw, &[0.0, 0.0, 0.0, 1.0]);
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Parameters>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut parameters),
            )?;
            device.CreateVertexShader(
                include_bytes!(concat!(env!("OUT_DIR"), "/fullscreen.cso")),
                None,
                Some(&mut vertex),
            )?;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            device.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    DepthClipEnable: true.into(),
                    ScissorEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut rasterizer),
            )?;
        }
        let parameters = made(parameters)?;
        // These never change; the context is only used by this recorder.
        // SAFETY: all objects belong to this device, and the context keeps references.
        unsafe {
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.PSSetConstantBuffers(0, Some(&[Some(parameters.clone())]));
            context.PSSetSamplers(0, Some(&[sampler]));
            context.RSSetState(rasterizer.as_ref());
        }
        Ok(Self {
            overlay_shader: pixel_shader(&device, include_bytes!(concat!(env!("OUT_DIR"), "/overlay.cso")))?,
            turn_shader: pixel_shader(&device, include_bytes!(concat!(env!("OUT_DIR"), "/turn.cso")))?,
            vertex_shader: made(vertex)?,
            device,
            context,
            size,
            format,
            screen,
            composed,
            drawn: PixelRect::default(),
            screen_changed: true,
            pointer: None,
            parameters,
        })
    }

    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// Copies a part of a monitor's picture. `from` is on the desktop, relative to the monitor, and `to` is where it
    /// appears in the recording.
    pub fn copy_screen(&mut self, source: &ID3D11Texture2D, turn: Turn, from: PixelRect, to: (i32, i32)) -> Result<()> {
        let mut description = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: plain call.
        unsafe { source.GetDesc(&mut description) };
        if turn.is_upright() && description.Format == DXGI_FORMAT_B8G8R8A8_UNORM {
            // The screen may just have become smaller than the area.
            let from = from.intersect(&PixelRect::new(0, 0, description.Width as i32, description.Height as i32));
            if from.is_empty() {
                return Ok(());
            }
            let part = D3D11_BOX {
                left: from.x as u32,
                top: from.y as u32,
                front: 0,
                right: from.right() as u32,
                bottom: from.bottom() as u32,
                back: 1,
            };
            // SAFETY: the box is inside the source, and the caller keeps the target inside the canvas.
            unsafe {
                self.context.CopySubresourceRegion(
                    &self.screen.texture,
                    0,
                    to.0 as u32,
                    to.1 as u32,
                    0,
                    source,
                    0,
                    Some(&part),
                );
            }
        } else {
            let mut read = None;
            // SAFETY: the output is valid.
            unsafe { self.device.CreateShaderResourceView(source, None, Some(&mut read))? };
            let start = turn.at(from.x - to.0, from.y - to.1);
            let parameters = Parameters {
                origin: [start.0 as f32, start.1 as f32, 0.0, 0.0],
                steps: [turn.across.0 as f32, turn.across.1 as f32, turn.down.0 as f32, turn.down.1 as f32],
                ..Default::default()
            };
            let target = PixelRect::new(to.0, to.1, from.width, from.height);
            self.draw(&self.screen.draw, &self.turn_shader, &[read], &parameters, target, self.size);
        }
        self.screen_changed = true;
        Ok(())
    }

    /// Replaces the whole screen with 32-bit BGR rows from top to bottom without padding.
    pub fn set_screen(&mut self, pixels: &[u8]) {
        let pitch = self.size.0 as usize * 4;
        assert!(pixels.len() >= pitch * self.size.1 as usize);
        // SAFETY: the length was checked.
        unsafe {
            self.context.UpdateSubresource(&self.screen.texture, 0, None, pixels.as_ptr().cast(), pitch as u32, 0)
        };
        self.screen_changed = true;
    }

    pub fn set_pointer(&mut self, picture: &CursorPicture) -> Result<()> {
        if self.pointer.as_ref().is_some_and(|p| p.key == picture.key) {
            return Ok(());
        }
        let description = texture_description(
            picture.width,
            picture.height * 2,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE,
        );
        let pitch = picture.width as usize * 4;
        assert!(picture.pixels.len() >= pitch * picture.height as usize * 2);
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: picture.pixels.as_ptr().cast(),
            SysMemPitch: pitch as u32,
            SysMemSlicePitch: 0,
        };
        let (mut texture, mut read) = (None, None);
        // SAFETY: the pixels cover the described texture, and the outputs are valid.
        unsafe {
            self.device.CreateTexture2D(&description, Some(&data), Some(&mut texture))?;
            self.device.CreateShaderResourceView(&made(texture)?, None, Some(&mut read))?;
        }
        self.pointer = Some(Pointer { key: picture.key, size: (picture.width, picture.height), picture: made(read)? });
        Ok(())
    }

    /// Draws the highlights and, if `pointer` says where its picture belongs, the mouse pointer over the screen.
    pub fn compose(&mut self, highlights: &Highlights, pointer: Option<(i32, i32)>) {
        let whole = PixelRect::new(0, 0, self.size.0, self.size.1);
        // SAFETY: both canvases have the same size and format, and the box is inside of them.
        unsafe {
            if self.screen_changed {
                self.context.CopyResource(&self.composed.texture, &self.screen.texture);
            } else if !self.drawn.is_empty() {
                let d = self.drawn;
                let part = D3D11_BOX {
                    left: d.x as u32,
                    top: d.y as u32,
                    front: 0,
                    right: d.right() as u32,
                    bottom: d.bottom() as u32,
                    back: 1,
                };
                let to = &self.composed.texture;
                self.context.CopySubresourceRegion(to, 0, part.left, part.top, 0, &self.screen.texture, 0, Some(&part));
            }
        }
        self.screen_changed = false;

        let mut parameters = Parameters { size: self.sizes(), ..Default::default() };
        let mut bounds = highlights.bounds();
        if let Some(lens) = highlights.lens {
            parameters.lens = [lens.x as f32, lens.y as f32, lens.radius as f32, lens.zoom as f32];
            parameters.counts[1] = 1;
        }
        let rings = highlights.rings.len().min(MAX_RINGS);
        parameters.counts[0] = rings as u32;
        for (i, ring) in highlights.rings[..rings].iter().enumerate() {
            let channel = |shift: u32| (ring.color >> shift & 0xFF) as f32 / 255.0;
            parameters.shapes[i] = [ring.x as f32, ring.y as f32, ring.inner as f32, ring.outer as f32];
            parameters.paints[i] = [channel(16), channel(8), channel(0), ring.opacity as f32];
        }
        let mut picture = None;
        if let (Some((x, y)), Some(p)) = (pointer, &self.pointer) {
            parameters.pointer = [x as f32, y as f32, p.size.0 as f32, p.size.1 as f32];
            parameters.counts[2] = 1;
            bounds = bounds.union(&PixelRect::new(x, y, p.size.0, p.size.1));
            picture = Some(p.picture.clone());
        }
        self.drawn = bounds.intersect(&whole);
        if !self.drawn.is_empty() {
            let inputs = [Some(self.screen.read.clone()), picture];
            self.draw(&self.composed.draw, &self.overlay_shader, &inputs, &parameters, self.drawn, self.size);
        }
    }

    fn sizes(&self) -> [f32; 4] {
        [self.size.0 as f32, self.size.1 as f32, self.format.width as f32, self.format.height as f32]
    }

    fn draw(
        &self,
        target: &ID3D11RenderTargetView,
        shader: &ID3D11PixelShader,
        inputs: &[Option<ID3D11ShaderResourceView>],
        parameters: &Parameters,
        part: PixelRect,
        size: (i32, i32),
    ) {
        let viewport =
            D3D11_VIEWPORT { Width: size.0 as f32, Height: size.1 as f32, MaxDepth: 1.0, ..Default::default() };
        let scissor = RECT { left: part.x, top: part.y, right: part.right(), bottom: part.bottom() };
        // SAFETY: all objects belong to this device, and the parameters have the size of the buffer.
        unsafe {
            let c = &self.context;
            c.UpdateSubresource(&self.parameters, 0, None, (parameters as *const Parameters).cast(), 0, 0);
            c.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            c.RSSetViewports(Some(&[viewport]));
            c.RSSetScissorRects(Some(&[scissor]));
            c.VSSetShader(&self.vertex_shader, None);
            c.PSSetShader(shader, None);
            c.PSSetShaderResources(0, Some(inputs));
            c.Draw(3, 0);
            // A texture cannot be read and drawn into at the same time.
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None, None]));
        }
    }

    /// The finished picture, copied back from the graphics card.
    #[cfg(test)]
    pub fn read_back(&self) -> Result<Vec<u32>> {
        let reader = Staging::new(&self.device, self.size.0, self.size.1, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        let mut bytes = vec![0; (self.size.0 * self.size.1 * 4) as usize];
        // SAFETY: same size and format.
        unsafe { self.context.CopyResource(&reader.0, &self.composed.texture) };
        reader.read(
            &self.context,
            self.size.0 as usize * 4,
            self.size.1 as usize,
            &mut bytes,
            self.size.0 as usize * 4,
        )?;
        Ok(bytes.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0])).collect())
    }
}

fn pixel_shader(device: &ID3D11Device, code: &[u8]) -> Result<ID3D11PixelShader> {
    let mut shader = None;
    // SAFETY: the byte code comes from the shader compiler, and the output is valid.
    unsafe { device.CreatePixelShader(code, None, Some(&mut shader))? };
    made(shader)
}

/// Converts and scales with the video unit of the graphics card.
pub(crate) struct VideoConverter {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    context_base: ID3D11DeviceContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    /// One for each texture of the pool. The view keeps its texture alive, so a pointer is never reused.
    outputs: Vec<(*mut std::ffi::c_void, u32, ID3D11VideoProcessorOutputView)>,
}

impl VideoConverter {
    pub fn new(compositor: &Compositor) -> Result<Self> {
        let device: ID3D11VideoDevice = compositor.device.cast()?;
        let context: ID3D11VideoContext = compositor.context.cast()?;
        let format = &compositor.format;
        let rate = DXGI_RATIONAL { Numerator: format.frame_rate.per_second(), Denominator: 1 };
        let description = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: compositor.size.0 as u32,
            InputHeight: compositor.size.1 as u32,
            OutputFrameRate: rate,
            OutputWidth: format.width as u32,
            OutputHeight: format.height as u32,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: all objects belong to the same device, and the descriptions and outputs are valid.
        unsafe {
            let enumerator = device.CreateVideoProcessorEnumerator(&description)?;
            let processor = device.CreateVideoProcessor(&enumerator, 0)?;
            let mut input = None;
            device.CreateVideoProcessorInputView(
                &compositor.composed.texture,
                &enumerator,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                    },
                },
                Some(&mut input),
            )?;
            context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // No sharpening or color improvements by the driver.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let colors: ID3D11VideoContext1 = context.cast()?;
            colors.VideoProcessorSetStreamColorSpace1(&processor, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            colors.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            Ok(Self {
                device,
                context,
                context_base: compositor.context.clone(),
                enumerator,
                processor,
                input: made(input)?,
                outputs: Vec::new(),
            })
        }
    }

    /// Writes the composed picture into one NV12 texture of the pool.
    pub fn convert(&mut self, target: &ID3D11Texture2D, index: u32) -> Result<()> {
        let key = target.as_raw();
        let position = match self.outputs.iter().position(|o| o.0 == key && o.1 == index) {
            Some(position) => position,
            None => {
                let mut description = D3D11_TEXTURE2D_DESC::default();
                let mut view = None;
                // SAFETY: the texture belongs to this device, and the description and output are valid.
                unsafe {
                    target.GetDesc(&mut description);
                    let view_description = if description.ArraySize > 1 {
                        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY,
                            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                                Texture2DArray: D3D11_TEX2D_ARRAY_VPOV {
                                    MipSlice: 0,
                                    FirstArraySlice: index,
                                    ArraySize: 1,
                                },
                            },
                        }
                    } else {
                        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                            },
                        }
                    };
                    self.device.CreateVideoProcessorOutputView(
                        target,
                        &self.enumerator,
                        &view_description,
                        Some(&mut view),
                    )?;
                }
                self.outputs.push((key, index, made(view)?));
                self.outputs.len() - 1
            }
        };
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        };
        // SAFETY: the views belong to this processor. The reference in `stream` is dropped once, after the call.
        unsafe {
            let result = self.context.VideoProcessorBlt(
                &self.processor,
                &self.outputs[position].2,
                0,
                std::slice::from_ref(&stream),
            );
            std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
            result?;
            // Hands the work to the graphics card now instead of with the next picture.
            self.context_base.Flush();
        }
        Ok(())
    }
}

/// Memory the processor can read a texture from.
struct Staging(ID3D11Texture2D);

impl Staging {
    fn new(device: &ID3D11Device, width: i32, height: i32, format: DXGI_FORMAT) -> Result<Self> {
        let mut description = texture_description(width, height, format, D3D11_BIND_FLAG(0));
        description.Usage = D3D11_USAGE_STAGING;
        description.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        create_texture(device, &description).map(Self)
    }

    fn read(&self, context: &ID3D11DeviceContext, row: usize, rows: usize, out: &mut [u8], pitch: usize) -> Result<()> {
        assert!(row <= pitch && out.len() >= (rows - 1) * pitch + row);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: while mapped, every row of the texture has at least `row` readable bytes; the target was checked.
        unsafe {
            context.Map(&self.0, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for y in 0..rows {
                let from = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                std::ptr::copy_nonoverlapping(from, out.as_mut_ptr().add(y * pitch), row);
            }
            context.Unmap(&self.0, 0);
        }
        Ok(())
    }
}

/// Converts with shaders and copies the result to memory, for the encoder that works without the graphics card.
pub(crate) struct MemoryConverter {
    luma: (Canvas, Staging, ID3D11PixelShader),
    chroma: (Canvas, Staging, ID3D11PixelShader),
}

impl MemoryConverter {
    pub fn new(compositor: &Compositor) -> Result<Self> {
        let device = &compositor.device;
        let (width, height) = (compositor.format.width, compositor.format.height);
        let plane = |width, height, format, code| -> Result<_> {
            Ok((
                Canvas::new(device, width, height, format)?,
                Staging::new(device, width, height, format)?,
                pixel_shader(device, code)?,
            ))
        };
        Ok(Self {
            luma: plane(width, height, DXGI_FORMAT_R8_UNORM, include_bytes!(concat!(env!("OUT_DIR"), "/luma.cso")))?,
            chroma: plane(
                width / 2,
                height / 2,
                DXGI_FORMAT_R8G8_UNORM,
                include_bytes!(concat!(env!("OUT_DIR"), "/chroma.cso")),
            )?,
        })
    }

    /// Writes the composed picture as NV12 without padding.
    pub fn convert(&self, compositor: &Compositor, out: &mut [u8]) -> Result<()> {
        let (width, height) = (compositor.format.width, compositor.format.height);
        let parameters = Parameters { size: compositor.sizes(), ..Default::default() };
        for ((canvas, staging, shader), size) in
            [(&self.luma, (width, height)), (&self.chroma, (width / 2, height / 2))]
        {
            let whole = PixelRect::new(0, 0, size.0, size.1);
            compositor.draw(&canvas.draw, shader, &[Some(compositor.composed.read.clone())], &parameters, whole, size);
            // SAFETY: same size and format.
            unsafe { compositor.context.CopyResource(&staging.0, &canvas.texture) };
        }
        let (width, height) = (width as usize, height as usize);
        let (upper, lower) = out.split_at_mut(width * height);
        self.luma.1.read(&compositor.context, width, height, upper, width)?;
        self.chroma.1.read(&compositor.context, width, height / 2, lower, width)
    }
}
