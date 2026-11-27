//! A Metal device without a GPU, for engines that require Metal.
//!
//! Flutter 3.50's iOS engine only renders through Impeller on Metal: it
//! creates an `MTLDevice`, command queues, shader libraries, pipeline states,
//! and textures before the first frame, and gets each frame's drawable from a
//! `CAMetalLayer`. Ycode draws frames from the engine's display lists (see
//! `SurfaceFrame::Submit` in `simulator.rs`), so the GPU objects only need to
//! behave like Metal's: creation succeeds, descriptors keep the properties
//! set on them, textures report the size they were made with, buffers have
//! memory behind `contents`, and command buffers call their scheduled and
//! completed handlers when committed. Nothing is drawn by these objects.
//!
//! Ycode answers `MTLCreateSystemDefaultDevice` with this device only for an
//! engine without a software fallback; older engines keep rendering without
//! Metal.

use std::collections::{BTreeMap, VecDeque};

use crate::simulator_darwin::SyntheticClass;
use crate::simulator_services::{Args, Reply, ServiceObject, ServicesGuest};

/// `MTLPixelFormatBGRA8Unorm`, the default pixel format of a `CAMetalLayer`.
const PIXEL_FORMAT_BGRA8: u64 = 80;
/// `MTLCommandBufferStatusCompleted`.
const STATUS_COMPLETED: u64 = 4;
/// `MTLCommandBufferStatusCommitted`.
const STATUS_NOT_ENQUEUED: u64 = 0;
/// The largest buffer the device allocates, in bytes.
const MAX_BUFFER_BYTES: u64 = 256 * 1024 * 1024;

/// What a Metal object is.
#[derive(Clone, Debug, PartialEq)]
pub enum MetalKind {
    Device,
    CommandQueue,
    Library,
    Function,
    RenderPipelineState,
    ComputePipelineState,
    DepthStencilState,
    SamplerState,
    Texture,
    Buffer { contents: u64, length: u64 },
    CommandBuffer {
        status: u64,
        /// Copied `addScheduledHandler:` and `addCompletedHandler:` blocks,
        /// in the order Metal calls them.
        handlers: Vec<(bool, u64)>,
    },
    /// Render, blit, and compute command encoders.
    Encoder,
    /// A `CAMetalDrawable` from a layer's `nextDrawable`.
    Drawable,
    CaptureManager,
    CaptureScope,
    /// A `CAMetalLayer`.
    Layer,
    /// A descriptor, or another object that only keeps its properties.
    Descriptor(SyntheticClass),
}

/// A Metal object: its kind and the properties set on it. A property is an
/// integer, the bits of a double, or a child object a getter created.
#[derive(Clone, Debug, PartialEq)]
pub struct MetalObject {
    pub kind: MetalKind,
    pub properties: BTreeMap<Vec<u8>, u64>,
}

impl MetalObject {
    fn new(kind: MetalKind) -> Self {
        Self {
            kind,
            properties: BTreeMap::new(),
        }
    }

    pub fn class(&self) -> SyntheticClass {
        match self.kind {
            MetalKind::Layer => SyntheticClass::CaMetalLayer,
            MetalKind::Descriptor(class) => class,
            MetalKind::CaptureManager => SyntheticClass::MtlCaptureManager,
            _ => SyntheticClass::MtlObject,
        }
    }

    fn property(&self, name: &[u8]) -> Option<u64> {
        self.properties.get(name).copied()
    }

    fn float(&self, name: &[u8]) -> Option<f64> {
        self.property(name).map(f64::from_bits)
    }
}

/// Whether Ycode answers messages to instances of `class` here.
pub fn is_metal_class(class: SyntheticClass) -> bool {
    matches!(
        class,
        SyntheticClass::CaMetalLayer
            | SyntheticClass::MtlCaptureManager
            | SyntheticClass::MtlCommandBufferDescriptor
            | SyntheticClass::MtlComputePipelineDescriptor
            | SyntheticClass::MtlDepthStencilDescriptor
            | SyntheticClass::MtlFunctionConstantValues
            | SyntheticClass::MtlRenderPassDescriptor
            | SyntheticClass::MtlRenderPipelineColorAttachmentDescriptor
            | SyntheticClass::MtlRenderPipelineDescriptor
            | SyntheticClass::MtlSamplerDescriptor
            | SyntheticClass::MtlStencilDescriptor
            | SyntheticClass::MtlTextureDescriptor
            | SyntheticClass::MtlVertexDescriptor
            | SyntheticClass::MpsImageBilinearScale
            | SyntheticClass::MtlObject
    )
}

/// The new instance for `alloc` of a Metal class.
pub fn new_instance(class: SyntheticClass) -> Option<MetalObject> {
    if !is_metal_class(class) {
        return None;
    }
    Some(match class {
        SyntheticClass::CaMetalLayer => layer(),
        SyntheticClass::MtlCaptureManager => MetalObject::new(MetalKind::CaptureManager),
        class => descriptor(class),
    })
}

fn layer() -> MetalObject {
    let mut layer = MetalObject::new(MetalKind::Layer);
    layer
        .properties
        .insert(b"pixelFormat".to_vec(), PIXEL_FORMAT_BGRA8);
    layer
        .properties
        .insert(b"contentsScale".to_vec(), 1.0_f64.to_bits());
    layer
        .properties
        .insert(b"framebufferOnly".to_vec(), 1);
    layer
}

fn descriptor(class: SyntheticClass) -> MetalObject {
    let mut object = MetalObject::new(MetalKind::Descriptor(class));
    // Metal's descriptor defaults that Impeller reads back.
    let defaults: &[(&[u8], u64)] = match class {
        SyntheticClass::MtlTextureDescriptor => &[
            (b"textureType", 2), // MTLTextureType2D
            (b"pixelFormat", 70), // MTLPixelFormatRGBA8Unorm
            (b"width", 1),
            (b"height", 1),
            (b"depth", 1),
            (b"mipmapLevelCount", 1),
            (b"sampleCount", 1),
            (b"arrayLength", 1),
            (b"usage", 1), // MTLTextureUsageShaderRead
        ],
        SyntheticClass::MtlRenderPipelineDescriptor => &[(b"rasterSampleCount", 1), (b"sampleCount", 1)],
        _ => &[],
    };
    for &(name, value) in defaults {
        object.properties.insert(name.to_vec(), value);
    }
    object
}

/// The device the app gets from `MTLCreateSystemDefaultDevice`.
pub fn system_default_device(guest: &mut dyn ServicesGuest, metal: &mut Metal) -> Result<u64, String> {
    if let Some(device) = metal.device {
        return Ok(device);
    }
    let device = alloc(guest, MetalObject::new(MetalKind::Device))?;
    metal.device = Some(device);
    Ok(device)
}

/// Metal's state across messages.
#[derive(Debug, Default)]
pub struct Metal {
    device: Option<u64>,
    capture_manager: Option<u64>,
    /// Blocks to call before the current message returns.
    pending: VecDeque<(u64, [u64; 3])>,
}

impl Metal {
    /// The next block the current message calls before it returns.
    pub fn next_block(&mut self) -> Option<(u64, [u64; 3])> {
        self.pending.pop_front()
    }
}

fn alloc(guest: &mut dyn ServicesGuest, object: MetalObject) -> Result<u64, String> {
    guest.alloc(ServiceObject::Metal(object))
}

fn metal(guest: &dyn ServicesGuest, address: u64) -> Option<&MetalObject> {
    match guest.object(address) {
        Some(ServiceObject::Metal(object)) => Some(object),
        _ => None,
    }
}

fn metal_mut(guest: &mut dyn ServicesGuest, address: u64) -> Option<&mut MetalObject> {
    match guest.object_mut(address) {
        Some(ServiceObject::Metal(object)) => Some(object),
        _ => None,
    }
}

/// The argument register that holds a block the call keeps, which the caller
/// copies before Metal sees it.
pub fn block_argument(selector: &[u8]) -> Option<usize> {
    match selector {
        b"addCompletedHandler:" | b"addScheduledHandler:" => Some(2),
        _ => None,
    }
}

/// The child objects that getters of these names return, created on first use.
fn is_child_property(name: &[u8]) -> bool {
    matches!(
        name,
        b"colorAttachments"
            | b"depthAttachment"
            | b"stencilAttachment"
            | b"layouts"
            | b"attributes"
            | b"frontFaceStencil"
            | b"backFaceStencil"
            | b"vertexDescriptor"
            | b"buffers"
            | b"vertexBuffers"
            | b"fragmentBuffers"
    )
}

/// Handles a class message to a Metal class.
pub fn class_message(
    metal: &mut Metal,
    class: SyntheticClass,
    selector: &[u8],
    args: &Args,
    guest: &mut dyn ServicesGuest,
) -> Result<Option<Reply>, String> {
    let x = &args.x;
    let value = match (class, selector) {
        (_, b"class" | b"self" | b"retain" | b"autorelease" | b"hash") => x[0],
        (_, b"isEqual:") => u64::from(x[0] == x[2]),
        (_, b"release") => 0,
        (SyntheticClass::MtlCaptureManager, b"sharedCaptureManager") => {
            if let Some(manager) = metal.capture_manager {
                manager
            } else {
                let manager = alloc(guest, MetalObject::new(MetalKind::CaptureManager))?;
                metal.capture_manager = Some(manager);
                manager
            }
        }
        (SyntheticClass::MtlTextureDescriptor, b"texture2DDescriptorWithPixelFormat:width:height:mipmapped:") => {
            let mut object = descriptor(class);
            object.properties.insert(b"pixelFormat".to_vec(), x[2]);
            object.properties.insert(b"width".to_vec(), x[3]);
            object.properties.insert(b"height".to_vec(), x[4]);
            if x[5] & 0xff != 0 {
                let levels = 64 - (x[3].max(x[4]).max(1)).leading_zeros() as u64;
                object.properties.insert(b"mipmapLevelCount".to_vec(), levels);
            }
            alloc(guest, object)?
        }
        (
            _,
            b"alloc" | b"allocWithZone:" | b"new" | b"vertexDescriptor" | b"renderPassDescriptor" | b"layer",
        ) => match new_instance(class) {
            Some(object) => alloc(guest, object)?,
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    Ok(Some(Reply::Value(value)))
}

/// Handles a message to a Metal object.
pub fn instance_message(
    metal: &mut Metal,
    receiver: u64,
    selector: &[u8],
    args: &Args,
    guest: &mut dyn ServicesGuest,
) -> Result<Option<Reply>, String> {
    let Some(object) = self::metal(guest, receiver).cloned() else {
        return Ok(None);
    };
    let x = &args.x;
    if trace() {
        eprintln!(
            "[ycode-metal] {:?} {receiver:#x} {} {:x?}",
            object.kind,
            String::from_utf8_lossy(selector),
            &x[2..5]
        );
    }
    let value = match (&object.kind, selector) {
        (_, b"init" | b"self" | b"retain" | b"autorelease" | b"copy" | b"mutableCopy") => receiver,
        (_, b"release" | b"dealloc") => 0,
        (_, b"isKindOfClass:" | b"isMemberOfClass:") => {
            let wanted = x[2];
            let mut class = Some(object.class());
            let mut matched = false;
            while let Some(current) = class {
                if guest.class_address(current) == wanted {
                    matched = true;
                    break;
                }
                class = current.superclass();
            }
            u64::from(matched)
        }
        (_, b"conformsToProtocol:" | b"respondsToSelector:") => 1,
        (_, b"hash") => receiver,
        (_, b"isEqual:") => u64::from(receiver == x[2]),
        (_, b"description" | b"debugDescription") => {
            let text = format!("<{:?} {receiver:#x}>", object.kind);
            guest.string(text.as_bytes())?
        }
        (_, b"label") => object.property(b"label").unwrap_or(0),
        (MetalKind::Device, b"name") => guest.string(b"Apple iOS simulator GPU")?,
        (MetalKind::Device, b"newCommandQueue" | b"newCommandQueueWithMaxCommandBufferCount:") => {
            child(guest, receiver, MetalKind::CommandQueue)?
        }
        (MetalKind::Device, b"newLibraryWithData:error:" | b"newLibraryWithURL:error:" | b"newDefaultLibrary") => {
            clear_error(guest, x[3])?;
            child(guest, receiver, MetalKind::Library)?
        }
        (MetalKind::Device, b"newLibraryWithSource:options:error:") => {
            clear_error(guest, x[4])?;
            child(guest, receiver, MetalKind::Library)?
        }
        (MetalKind::Device, b"newLibraryWithSource:options:completionHandler:") => {
            let library = child(guest, receiver, MetalKind::Library)?;
            return call_block(metal, x[4], [library, 0, 0], 0);
        }
        (MetalKind::Device, b"newBufferWithLength:options:") => buffer(guest, receiver, x[2], None)?,
        (MetalKind::Device, b"newBufferWithBytes:length:options:") => {
            buffer(guest, receiver, x[3], Some(x[2]))?
        }
        (MetalKind::Device, b"newTextureWithDescriptor:" | b"newTextureWithDescriptor:iosurface:plane:") => {
            texture(guest, receiver, x[2])?
        }
        (MetalKind::Device, b"newSamplerStateWithDescriptor:") => {
            child(guest, receiver, MetalKind::SamplerState)?
        }
        (MetalKind::Device, b"newDepthStencilStateWithDescriptor:") => {
            child(guest, receiver, MetalKind::DepthStencilState)?
        }
        (MetalKind::Device, b"newRenderPipelineStateWithDescriptor:error:") => {
            clear_error(guest, x[3])?;
            child(guest, receiver, MetalKind::RenderPipelineState)?
        }
        (MetalKind::Device, b"newRenderPipelineStateWithDescriptor:completionHandler:") => {
            let state = child(guest, receiver, MetalKind::RenderPipelineState)?;
            return call_block(metal, x[3], [state, 0, 0], 0);
        }
        (MetalKind::Device, b"newComputePipelineStateWithDescriptor:options:completionHandler:") => {
            let state = child(guest, receiver, MetalKind::ComputePipelineState)?;
            return call_block(metal, x[4], [state, 0, 0], 0);
        }
        (MetalKind::Device, b"newComputePipelineStateWithFunction:error:") => {
            clear_error(guest, x[3])?;
            child(guest, receiver, MetalKind::ComputePipelineState)?
        }
        (MetalKind::Device, name) if name.starts_with(b"new") => {
            child(guest, receiver, MetalKind::Descriptor(SyntheticClass::MtlObject))?
        }
        // Every GPU family and feature set: Impeller picks its best paths.
        (MetalKind::Device, b"supportsFamily:" | b"supportsFeatureSet:" | b"supportsTextureSampleCount:") => 1,
        (MetalKind::Device, b"hasUnifiedMemory" | b"supportsShaderBarycentricCoordinates" | b"areProgrammableSamplePositionsSupported") => 1,
        (MetalKind::Device, b"minimumLinearTextureAlignmentForPixelFormat:" | b"minimumTextureBufferAlignmentForPixelFormat:") => 16,
        (MetalKind::Device, b"maxBufferLength" | b"recommendedMaxWorkingSetSize") => MAX_BUFFER_BYTES,
        (MetalKind::Device, b"maxThreadgroupMemoryLength") => 32 * 1024,
        (MetalKind::Device, b"registryID") => 1,
        (MetalKind::CommandQueue, b"commandBuffer" | b"commandBufferWithUnretainedReferences" | b"commandBufferWithDescriptor:") => {
            child(
                guest,
                receiver,
                MetalKind::CommandBuffer {
                    status: STATUS_NOT_ENQUEUED,
                    handlers: Vec::new(),
                },
            )?
        }
        (MetalKind::CommandQueue, b"device") | (MetalKind::Library, b"device") => {
            object.property(b"device").unwrap_or(0)
        }
        (
            MetalKind::CommandBuffer { .. },
            b"renderCommandEncoderWithDescriptor:"
            | b"blitCommandEncoder"
            | b"computeCommandEncoder"
            | b"computeCommandEncoderWithDispatchType:"
            | b"parallelRenderCommandEncoderWithDescriptor:",
        ) => child(guest, receiver, MetalKind::Encoder)?,
        (MetalKind::CommandBuffer { .. }, b"addCompletedHandler:" | b"addScheduledHandler:") => {
            if let Some(MetalObject {
                kind: MetalKind::CommandBuffer { handlers, .. },
                ..
            }) = metal_mut(guest, receiver)
            {
                handlers.push((selector == b"addCompletedHandler:", x[2]));
            }
            0
        }
        (MetalKind::CommandBuffer { .. }, b"commit") => {
            // The GPU has nothing to do: the buffer is scheduled and completes
            // at once, scheduled handlers first.
            let mut handlers = Vec::new();
            if let Some(MetalObject {
                kind: MetalKind::CommandBuffer { status, handlers: kept },
                ..
            }) = metal_mut(guest, receiver)
            {
                *status = STATUS_COMPLETED;
                handlers = std::mem::take(kept);
            }
            handlers.sort_by_key(|&(completed, _)| completed);
            for (_, block) in handlers {
                metal.pending.push_back((block, [receiver, 0, 0]));
            }
            if metal.pending.is_empty() {
                0
            } else {
                return Ok(Some(Reply::CallPending { value: 0 }));
            }
        }
        (MetalKind::CommandBuffer { status, .. }, b"status") => *status,
        (MetalKind::CommandBuffer { .. }, b"GPUStartTime" | b"GPUEndTime" | b"kernelStartTime" | b"kernelEndTime") => {
            return Ok(Some(Reply::Float(0.0)));
        }
        (MetalKind::CommandBuffer { .. }, b"error" | b"logs") => 0,
        (MetalKind::Library, b"newFunctionWithName:") => function(guest, receiver, x[2])?,
        (MetalKind::Library, b"newFunctionWithName:constantValues:error:") => {
            clear_error(guest, x[4])?;
            function(guest, receiver, x[2])?
        }
        (MetalKind::Library, b"newFunctionWithName:constantValues:completionHandler:") => {
            let function = function(guest, receiver, x[2])?;
            return call_block(metal, x[4], [function, 0, 0], 0);
        }
        (MetalKind::Library, b"functionNames") => guest.array(Vec::new())?,
        (MetalKind::Function, b"name") => object.property(b"name").unwrap_or(0),
        (MetalKind::Function, b"functionType") => object.property(b"functionType").unwrap_or(1),
        (MetalKind::RenderPipelineState | MetalKind::ComputePipelineState, b"maxTotalThreadsPerThreadgroup") => 1024,
        (MetalKind::RenderPipelineState | MetalKind::ComputePipelineState, b"threadExecutionWidth") => 32,
        (MetalKind::Buffer { contents, .. }, b"contents") => *contents,
        (MetalKind::Buffer { length, .. }, b"length" | b"allocatedSize") => *length,
        (MetalKind::Texture, b"newTextureViewWithPixelFormat:") => {
            let mut view = object.clone();
            view.properties.insert(b"pixelFormat".to_vec(), x[2]);
            alloc(guest, view)?
        }
        (MetalKind::Texture, b"iosurface" | b"buffer" | b"parentTexture") => 0,
        (MetalKind::Texture, b"isFramebufferOnly") => object.property(b"framebufferOnly").unwrap_or(0),
        (MetalKind::Drawable, b"texture") => object.property(b"texture").unwrap_or(0),
        (MetalKind::Drawable, b"layer") => object.property(b"layer").unwrap_or(0),
        (MetalKind::Layer, b"nextDrawable") => drawable(guest, receiver, &object)?,
        (MetalKind::Layer, b"drawableSize") => {
            let [width, height] = drawable_size(&object);
            return Ok(Some(Reply::Pair(width, height)));
        }
        (MetalKind::Layer, b"setDrawableSize:") => {
            set(guest, receiver, b"drawableWidth", args.d[0].to_bits());
            set(guest, receiver, b"drawableHeight", args.d[1].to_bits());
            0
        }
        (MetalKind::Layer, b"contentsScale" | b"rasterizationScale") => {
            return Ok(Some(Reply::Float(object.float(b"contentsScale").unwrap_or(1.0))));
        }
        (MetalKind::Layer, b"setContentsScale:") => {
            set(guest, receiver, b"contentsScale", args.d[0].to_bits());
            0
        }
        (MetalKind::Layer, b"frame" | b"bounds") => {
            let rect = layer_rect(&object);
            return Ok(Some(Reply::Rect(rect)));
        }
        (MetalKind::Layer, b"setFrame:" | b"setBounds:") => {
            for (name, value) in [b"x" as &[u8], b"y", b"width", b"height"].into_iter().zip(args.d) {
                set(guest, receiver, name, value.to_bits());
            }
            0
        }
        (MetalKind::Layer, b"sublayers" | b"superlayer" | b"delegate" | b"contents" | b"mask") => {
            object.property(selector).unwrap_or(0)
        }
        (MetalKind::CaptureManager, b"isCapturing") => 0,
        (MetalKind::CaptureManager, b"newCaptureScopeWithDevice:" | b"newCaptureScopeWithCommandQueue:") => {
            child(guest, receiver, MetalKind::CaptureScope)?
        }
        (MetalKind::CaptureManager, b"startCaptureWithDescriptor:error:") => {
            clear_error(guest, x[3])?;
            0
        }
        (_, b"objectAtIndexedSubscript:") => {
            let name = format!("[{}]", x[2]).into_bytes();
            match object.property(&name) {
                Some(child) => child,
                None => {
                    let class = match object.kind {
                        MetalKind::Descriptor(SyntheticClass::MtlRenderPipelineDescriptor) => {
                            SyntheticClass::MtlRenderPipelineColorAttachmentDescriptor
                        }
                        _ => SyntheticClass::MtlObject,
                    };
                    let child = alloc(guest, descriptor(class))?;
                    set(guest, receiver, &name, child);
                    child
                }
            }
        }
        (_, b"setObject:atIndexedSubscript:") => {
            let name = format!("[{}]", x[3]).into_bytes();
            set(guest, receiver, &name, x[2]);
            0
        }
        (_, name) if is_child_property(name) => match object.property(name) {
            Some(child) => child,
            None => {
                let class = if name == b"vertexDescriptor" {
                    SyntheticClass::MtlVertexDescriptor
                } else if name.ends_with(b"Stencil") {
                    SyntheticClass::MtlStencilDescriptor
                } else {
                    SyntheticClass::MtlObject
                };
                let child = alloc(guest, descriptor(class))?;
                set(guest, receiver, name, child);
                child
            }
        },
        // A one-argument setter keeps its integer or object argument.
        (_, name) if is_setter(name) => {
            let property = setter_property(name);
            if object.properties.contains_key(property.as_slice())
                || !is_float_setter(&property)
            {
                set(guest, receiver, &property, x[2]);
            } else {
                set(guest, receiver, &property, args.d[0].to_bits());
            }
            0
        }
        // Other setters and encoder commands have no effect without a GPU.
        (_, name) if name.contains(&b':') => 0,
        (_, name) => match object.property(name) {
            Some(value) => value,
            None => {
                if trace() {
                    eprintln!(
                        "[ycode-metal] {:?} {} -> 0",
                        object.kind,
                        String::from_utf8_lossy(name)
                    );
                }
                0
            }
        },
    };
    Ok(Some(Reply::Value(value)))
}

/// Whether `YCODE_TRACE_METAL` asks to log Metal messages.
fn trace() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("YCODE_TRACE_METAL").is_some())
}

/// Calls `block` with `args` before the message returns `value`.
fn call_block(metal: &mut Metal, block: u64, args: [u64; 3], value: u64) -> Result<Option<Reply>, String> {
    if block == 0 {
        return Ok(Some(Reply::Value(value)));
    }
    metal.pending.push_back((block, args));
    Ok(Some(Reply::CallPending { value }))
}

/// A library function named `name`. Without the compiled library to read,
/// its stage comes from Impeller's naming: `…_vertex_main`, `…_fragment_main`,
/// and compute kernels.
fn function(guest: &mut dyn ServicesGuest, library: u64, name: u64) -> Result<u64, String> {
    let text = guest.string_bytes(name).unwrap_or_default();
    // MTLFunctionTypeVertex, Fragment, Kernel.
    let stage = if text.ends_with(b"_vertex_main") || text.ends_with(b"_vertex") {
        1
    } else if text.ends_with(b"_fragment_main") || text.ends_with(b"_fragment") {
        2
    } else {
        3
    };
    let function = child(guest, library, MetalKind::Function)?;
    set(guest, function, b"name", name);
    set(guest, function, b"functionType", stage);
    Ok(function)
}

fn is_setter(name: &[u8]) -> bool {
    name.starts_with(b"set")
        && name.len() > 4
        && name[3].is_ascii_uppercase()
        && name.iter().filter(|&&b| b == b':').count() == 1
        && name.ends_with(b":")
}

/// `setFooBar:` names the property `fooBar`.
fn setter_property(name: &[u8]) -> Vec<u8> {
    let mut property = name[3..name.len() - 1].to_vec();
    // Leading acronyms such as `setRAddressMode:` keep their case.
    if property.get(1).is_none_or(|b| !b.is_ascii_uppercase()) {
        property[0] = property[0].to_ascii_lowercase();
    }
    property
}

/// Properties that take a floating-point value.
fn is_float_setter(property: &[u8]) -> bool {
    matches!(
        property,
        b"clearDepth"
            | b"lodMinClamp"
            | b"lodMaxClamp"
            | b"contentsScale"
            | b"rasterizationScale"
            | b"opacity"
            | b"cornerRadius"
            | b"presentedTime"
    )
}

fn set(guest: &mut dyn ServicesGuest, object: u64, name: &[u8], value: u64) {
    if let Some(object) = metal_mut(guest, object) {
        object.properties.insert(name.to_vec(), value);
    }
}

/// A new object that remembers the device or object that made it.
fn child(guest: &mut dyn ServicesGuest, parent: u64, kind: MetalKind) -> Result<u64, String> {
    let device = match metal(guest, parent) {
        Some(MetalObject {
            kind: MetalKind::Device,
            ..
        }) => parent,
        Some(object) => object.property(b"device").unwrap_or(0),
        None => 0,
    };
    let mut object = MetalObject::new(kind);
    object.properties.insert(b"device".to_vec(), device);
    alloc(guest, object)
}

/// Clears an `NSError **` out argument.
fn clear_error(guest: &mut dyn ServicesGuest, error: u64) -> Result<(), String> {
    if error != 0 {
        guest.write_bytes(error, &0_u64.to_le_bytes())?;
    }
    Ok(())
}

fn buffer(guest: &mut dyn ServicesGuest, device: u64, length: u64, bytes: Option<u64>) -> Result<u64, String> {
    if length > MAX_BUFFER_BYTES {
        return Ok(0);
    }
    let size = usize::try_from(length.max(1)).map_err(|_| "Metal buffer is too large.")?;
    let contents = guest.heap_alloc(size)?;
    if let Some(source) = bytes {
        let copy = guest
            .read_bytes(source, size)
            .ok_or("newBufferWithBytes: reads unmapped memory.")?;
        guest.write_bytes(contents, &copy)?;
    }
    child(guest, device, MetalKind::Buffer { contents, length })
}

/// A texture with a descriptor's properties.
fn texture(guest: &mut dyn ServicesGuest, device: u64, descriptor: u64) -> Result<u64, String> {
    let mut properties = metal(guest, descriptor)
        .map(|object| object.properties.clone())
        .unwrap_or_default();
    properties.insert(b"device".to_vec(), device);
    for (name, default) in [
        (b"textureType" as &[u8], 2),
        (b"depth", 1),
        (b"mipmapLevelCount", 1),
        (b"sampleCount", 1),
        (b"arrayLength", 1),
    ] {
        properties.entry(name.to_vec()).or_insert(default);
    }
    guest.alloc(ServiceObject::Metal(MetalObject {
        kind: MetalKind::Texture,
        properties,
    }))
}

fn drawable_size(layer: &MetalObject) -> [f64; 2] {
    match (layer.float(b"drawableWidth"), layer.float(b"drawableHeight")) {
        (Some(width), Some(height)) => [width, height],
        _ => {
            let scale = layer.float(b"contentsScale").unwrap_or(1.0);
            let rect = layer_rect(layer);
            [rect[2] * scale, rect[3] * scale]
        }
    }
}

fn layer_rect(layer: &MetalObject) -> [f64; 4] {
    [b"x" as &[u8], b"y", b"width", b"height"].map(|name| layer.float(name).unwrap_or(0.0))
}

/// The layer's next drawable, with a texture of the drawable size.
fn drawable(guest: &mut dyn ServicesGuest, layer: u64, object: &MetalObject) -> Result<u64, String> {
    let [width, height] = drawable_size(object);
    if width < 1.0 || height < 1.0 {
        return Ok(0);
    }
    let device = object.property(b"device").unwrap_or(0);
    let mut properties = BTreeMap::new();
    for (name, value) in [
        (b"device" as &[u8], device),
        (b"width", width as u64),
        (b"height", height as u64),
        (b"pixelFormat", object.property(b"pixelFormat").unwrap_or(PIXEL_FORMAT_BGRA8)),
        (b"textureType", 2),
        (b"depth", 1),
        (b"mipmapLevelCount", 1),
        (b"sampleCount", 1),
        (b"arrayLength", 1),
        // MTLTextureUsageRenderTarget, plus ShaderRead unless framebufferOnly.
        (b"usage", if object.property(b"framebufferOnly").unwrap_or(1) != 0 { 4 } else { 5 }),
        (b"framebufferOnly", object.property(b"framebufferOnly").unwrap_or(1)),
    ] {
        properties.insert(name.to_vec(), value);
    }
    let texture = guest.alloc(ServiceObject::Metal(MetalObject {
        kind: MetalKind::Texture,
        properties,
    }))?;
    let mut drawable = MetalObject::new(MetalKind::Drawable);
    drawable.properties.insert(b"texture".to_vec(), texture);
    drawable.properties.insert(b"layer".to_vec(), layer);
    alloc(guest, drawable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setters_name_their_properties() {
        assert!(is_setter(b"setPixelFormat:"));
        assert!(!is_setter(b"setBuffer:offset:atIndex:"));
        assert!(!is_setter(b"settings"));
        assert_eq!(setter_property(b"setPixelFormat:"), b"pixelFormat");
        assert_eq!(setter_property(b"setRAddressMode:"), b"RAddressMode");
        assert_eq!(setter_property(b"setSAddressMode:"), b"SAddressMode");
    }

    #[test]
    fn texture_descriptors_start_with_metal_defaults() {
        let object = descriptor(SyntheticClass::MtlTextureDescriptor);
        assert_eq!(object.property(b"textureType"), Some(2));
        assert_eq!(object.property(b"sampleCount"), Some(1));
        assert_eq!(object.class(), SyntheticClass::MtlTextureDescriptor);
    }

    #[test]
    fn layers_size_drawables_from_bounds_and_scale() {
        let mut object = layer();
        for (name, value) in [(b"width" as &[u8], 390.0_f64), (b"height", 844.0), (b"contentsScale", 3.0)] {
            object.properties.insert(name.to_vec(), value.to_bits());
        }
        assert_eq!(drawable_size(&object), [1170.0, 2532.0]);
        object.properties.insert(b"drawableWidth".to_vec(), 10.0_f64.to_bits());
        object.properties.insert(b"drawableHeight".to_vec(), 20.0_f64.to_bits());
        assert_eq!(drawable_size(&object), [10.0, 20.0]);
    }
}
