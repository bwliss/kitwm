//! Zero-copy scanout buffers for the DRM backend.
//!
//! Buffers are allocated with a layout that both the display's primary plane
//! and the Vulkan renderer accept. Asking for `Linear` alone is not enough:
//! NVIDIA neither allocates nor renders to linear scanout buffers, which used
//! to send every frame through a CPU readback.

use std::{os::fd::AsFd, time::Duration};

use anyhow::Context as _;
use glint::vulkan::{NativeRenderer, VulkanTexture};
use smithay::{
    backend::{
        allocator::{
            Fourcc, Modifier,
            dmabuf::{AsDmabuf as _, Dmabuf},
            gbm::{GbmAllocator, GbmBuffer, GbmBufferFlags, GbmDevice},
        },
        renderer::{Bind, ExportMem as _, Frame as _, Renderer as _},
    },
    reexports::drm::{
        ClientCapability,
        buffer::{Handle as BufferHandle, PlanarBuffer},
        control::{Device as ControlDevice, FbCmd2Flags, crtc, framebuffer},
    },
    utils::{Buffer, Physical, Rectangle, Size, Transform},
};

const BUFFERS: usize = 3;

pub(crate) struct GbmPresent {
    _allocator: GbmAllocator<std::fs::File>,
    _buffers: Vec<GbmBuffer>,
    pub(crate) textures: Vec<VulkanTexture>,
    pub(crate) framebuffers: Vec<framebuffer::Handle>,
    pub(crate) modifier: Modifier,
}

/// The same memory described to KMS without its alpha channel; primary planes
/// often refuse formats with alpha.
struct Opaque<'a>(&'a GbmBuffer);

impl PlanarBuffer for Opaque<'_> {
    fn size(&self) -> (u32, u32) {
        PlanarBuffer::size(self.0)
    }
    fn format(&self) -> Fourcc {
        opaque(PlanarBuffer::format(self.0))
    }
    fn modifier(&self) -> Option<Modifier> {
        PlanarBuffer::modifier(self.0)
    }
    fn pitches(&self) -> [u32; 4] {
        PlanarBuffer::pitches(self.0)
    }
    fn handles(&self) -> [Option<BufferHandle>; 4] {
        PlanarBuffer::handles(self.0)
    }
    fn offsets(&self) -> [u32; 4] {
        PlanarBuffer::offsets(self.0)
    }
}

fn opaque(format: Fourcc) -> Fourcc {
    match format {
        Fourcc::Argb8888 => Fourcc::Xrgb8888,
        Fourcc::Argb2101010 => Fourcc::Xrgb2101010,
        other => other,
    }
}

/// Modifiers listed for `format` in an `IN_FORMATS` plane property blob
/// (`struct drm_format_modifier_blob`).
fn modifiers_in_blob(blob: &[u8], format: Fourcc) -> Vec<Modifier> {
    let u32_at = |at: usize| {
        blob.get(at..at + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_ne_bytes)
    };
    let u64_at = |at: usize| {
        blob.get(at..at + 8)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u64::from_ne_bytes)
    };
    let parse = || -> Option<Vec<Modifier>> {
        let formats = u32_at(8)? as usize;
        let formats_at = u32_at(12)? as usize;
        let modifiers = u32_at(16)? as usize;
        let modifiers_at = u32_at(20)? as usize;
        let index = (0..formats).find(|i| u32_at(formats_at + i * 4) == Some(format as u32))?;
        let mut out = Vec::new();
        for i in 0..modifiers {
            // { u64 formats; u32 offset; u32 pad; u64 modifier; }
            let at = modifiers_at + i * 24;
            let mask = u64_at(at)?;
            let offset = u32_at(at + 8)? as usize;
            let modifier = Modifier::from(u64_at(at + 16)?);
            let listed = index
                .checked_sub(offset)
                .is_some_and(|bit| bit < 64 && mask & (1 << bit) != 0);
            if listed && !out.contains(&modifier) {
                out.push(modifier);
            }
        }
        Some(out)
    };
    parse().unwrap_or_default()
}

/// Layouts the primary plane of `crtc` can scan out for `format`.
fn plane_modifiers(
    card: &impl ControlDevice,
    crtc: crtc::Handle,
    format: Fourcc,
) -> std::io::Result<Vec<Modifier>> {
    const PRIMARY: u64 = 1;
    card.set_client_capability(ClientCapability::UniversalPlanes, true)?;
    let resources = card.resource_handles()?;
    for plane in card.plane_handles()? {
        let info = card.get_plane(plane)?;
        if !resources
            .filter_crtcs(info.possible_crtcs())
            .contains(&crtc)
        {
            continue;
        }
        let mut primary = false;
        let mut in_formats = None;
        for (property, value) in &card.get_properties(plane)? {
            match card.get_property(*property)?.name().to_bytes() {
                b"type" => primary = *value == PRIMARY,
                b"IN_FORMATS" => in_formats = Some(*value),
                _ => {}
            }
        }
        if !primary {
            continue;
        }
        return match in_formats {
            Some(blob) => Ok(modifiers_in_blob(&card.get_property_blob(blob)?, format)),
            None => Ok(Vec::new()),
        };
    }
    Ok(Vec::new())
}

fn allocate(
    card: &(impl ControlDevice + AsFd),
    renderer: &mut NativeRenderer,
    (width, height): (u32, u32),
    format: Fourcc,
    modifiers: &[Modifier],
) -> anyhow::Result<GbmPresent> {
    let file = std::fs::File::from(card.as_fd().try_clone_to_owned()?);
    let device = GbmDevice::new(file).context("opening the GBM device")?;
    let flags = GbmBufferFlags::SCANOUT | GbmBufferFlags::RENDERING;
    let mut allocator = GbmAllocator::new(device, flags);
    let mut buffers = Vec::new();
    let mut textures = Vec::new();
    let mut framebuffers = Vec::new();
    let mut fill = || -> anyhow::Result<Modifier> {
        // Every buffer has to share the first one's layout to be flipped.
        let mut wanted = modifiers.to_vec();
        for _ in 0..BUFFERS {
            let buffer = allocator
                .create_buffer_with_flags(width, height, format, &wanted, flags)
                .context("allocating a scanout buffer")?;
            let modifier = PlanarBuffer::modifier(&buffer).unwrap_or(Modifier::Invalid);
            anyhow::ensure!(
                modifier != Modifier::Invalid,
                "the driver did not report the buffer layout"
            );
            wanted = vec![modifier];
            let dmabuf = buffer.export().context("exporting the scanout buffer")?;
            textures.push(
                renderer
                    .vulkan_mut()
                    .import_dmabuf_as_target(&dmabuf)
                    .map_err(|err| anyhow::anyhow!("importing {modifier:?} into Vulkan: {err:?}"))?,
            );
            framebuffers.push(
                card.add_planar_framebuffer(&Opaque(&buffer), FbCmd2Flags::MODIFIERS)
                    .with_context(|| format!("adding a {modifier:?} framebuffer"))?,
            );
            buffers.push(buffer);
        }
        Ok(wanted[0])
    };
    let filled = fill().and_then(|modifier| {
        verify(renderer, &mut textures[0], width, height)?;
        Ok(modifier)
    });
    match filled {
        Ok(modifier) => Ok(GbmPresent {
            _allocator: allocator,
            _buffers: buffers,
            textures,
            framebuffers,
            modifier,
        }),
        Err(err) => {
            for framebuffer in framebuffers {
                let _ = card.destroy_framebuffer(framebuffer);
            }
            Err(err)
        }
    }
}

/// Renders into the buffer and reads a pixel back, so a layout the GPU only
/// pretends to support never reaches the screen.
fn verify(
    renderer: &mut NativeRenderer,
    texture: &mut VulkanTexture,
    width: u32,
    height: u32,
) -> anyhow::Result<()> {
    let size = Size::<i32, Physical>::from((width as i32, height as i32));
    let sync = {
        let mut target = renderer.bind(texture).context("binding the scanout buffer")?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut frame = loop {
            let _ = renderer.poll_shader_preparation();
            match renderer.render(&mut target, size, Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => anyhow::bail!("probe render failed: {err:?}"),
            }
        };
        frame.clear(
            [0.055, 0.055, 0.065, 1.0].into(),
            &[Rectangle::from_size(size)],
        )?;
        frame.finish()?
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !sync.is_reached() {
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "probe render did not finish"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let region = Rectangle::<i32, Buffer>::from_size((1, 1).into());
    let mapping = renderer.copy_texture(texture, region, Fourcc::Argb8888)?;
    let pixels = renderer.map_texture(&mapping)?;
    let dark_grey = pixels.len() >= 4
        && pixels[..3].iter().all(|&v| v <= 90)
        && pixels[..3].iter().max().unwrap() - pixels[..3].iter().min().unwrap() <= 32;
    anyhow::ensure!(dark_grey, "probe pixel mismatch {pixels:?}");
    Ok(())
}

pub(crate) fn try_gbm_present(
    card: &(impl ControlDevice + AsFd),
    crtc: crtc::Handle,
    renderer: &mut NativeRenderer,
    size: (u32, u32),
    format: Fourcc,
) -> Option<GbmPresent> {
    let displayable = plane_modifiers(card, crtc, opaque(format)).unwrap_or_else(|err| {
        tracing::warn!(?err, "reading the plane's buffer layouts failed");
        Vec::new()
    });
    let renderable = <NativeRenderer as Bind<Dmabuf>>::supported_formats(renderer);
    let tiled: Vec<Modifier> = displayable
        .into_iter()
        .filter(|modifier| !matches!(modifier, Modifier::Linear | Modifier::Invalid))
        .filter(|modifier| {
            renderable.as_ref().is_some_and(|formats| {
                formats
                    .iter()
                    .any(|entry| entry.code == format && entry.modifier == *modifier)
            })
        })
        .collect();
    for modifiers in [tiled.as_slice(), &[Modifier::Linear]] {
        if modifiers.is_empty() {
            continue;
        }
        match allocate(card, renderer, size, format, modifiers) {
            Ok(gbm) => {
                atomical::log_prod!("kitwm: GBM zero-copy present active ({:?})", gbm.modifier);
                return Some(gbm);
            }
            Err(err) => {
                atomical::log_warn_ii!("kitwm: scanout layouts {modifiers:?} unusable: {err:#}");
            }
        }
    }
    atomical::log_warn_ii!("kitwm: GBM zero-copy present unavailable; using readback present");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(formats: &[Fourcc], modifiers: &[(u64, u32, u64)]) -> Vec<u8> {
        let formats_at = 24u32;
        let modifiers_at = (formats_at + formats.len() as u32 * 4).next_multiple_of(8);
        let mut out = Vec::new();
        for value in [
            1,
            0,
            formats.len() as u32,
            formats_at,
            modifiers.len() as u32,
            modifiers_at,
        ] {
            out.extend(value.to_ne_bytes());
        }
        for format in formats {
            out.extend((*format as u32).to_ne_bytes());
        }
        out.resize(modifiers_at as usize, 0);
        for (mask, offset, modifier) in modifiers {
            out.extend(mask.to_ne_bytes());
            out.extend(offset.to_ne_bytes());
            out.extend(0u32.to_ne_bytes());
            out.extend(modifier.to_ne_bytes());
        }
        out
    }

    #[test]
    fn plane_layouts_are_read_per_format() {
        let blob = blob(
            &[Fourcc::Argb8888, Fourcc::Xrgb8888],
            &[(0b11, 0, 0), (0b10, 0, 0x0300_0000_0060_6014), (0b01, 0, 7), (0b1, 1, 9)],
        );
        assert_eq!(
            modifiers_in_blob(&blob, Fourcc::Xrgb8888),
            vec![
                Modifier::Linear,
                Modifier::from(0x0300_0000_0060_6014),
                Modifier::from(9)
            ]
        );
        assert!(modifiers_in_blob(&blob, Fourcc::Nv12).is_empty());
        assert!(modifiers_in_blob(&blob[..30], Fourcc::Xrgb8888).is_empty());
        assert!(modifiers_in_blob(&[], Fourcc::Xrgb8888).is_empty());
    }

    struct Card(std::fs::File);
    impl AsFd for Card {
        fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
            self.0.as_fd()
        }
    }
    impl smithay::reexports::drm::Device for Card {}
    impl ControlDevice for Card {}

    /// Needs a GPU with a connected display, but not control over it:
    /// `KIT_TEST_CARD=/dev/dri/card0 cargo test -p kitwm scanout -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real display card"]
    fn real_card_presents_without_readback() {
        let path = std::env::var("KIT_TEST_CARD").expect("KIT_TEST_CARD");
        let card = Card(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap(),
        );
        let crtc = card
            .resource_handles()
            .unwrap()
            .crtcs()
            .iter()
            .copied()
            .find(|crtc| card.get_crtc(*crtc).is_ok_and(|info| info.mode().is_some()))
            .expect("an active crtc");
        let node = smithay::backend::drm::DrmNode::from_file(&card)
            .ok()
            .and_then(|node| node.node_with_type(smithay::backend::drm::NodeType::Render))
            .and_then(Result::ok);
        let mut renderer = glint::vulkan::init_vulkan(node.as_ref()).unwrap();
        let (width, height) = (2560, 1440);
        let size = Size::<i32, Buffer>::from((width as i32, height as i32));
        renderer.prepare_output_format(Fourcc::Argb8888).unwrap();
        let mut target = renderer
            .create_exact_frame_target(Fourcc::Argb8888, size)
            .unwrap();
        verify(&mut renderer, &mut target, width, height).unwrap();
        let shown = plane_modifiers(&card, crtc, Fourcc::Xrgb8888).unwrap();
        eprintln!("plane layouts: {shown:?}");

        let mut readback = Vec::new();
        let mut frame = vec![0u8; (width * height * 4) as usize];
        for _ in 0..40 {
            let start = std::time::Instant::now();
            let mapping = renderer
                .copy_texture(&target, Rectangle::from_size(size), Fourcc::Argb8888)
                .unwrap();
            frame.copy_from_slice(renderer.map_texture(&mapping).unwrap());
            readback.push(start.elapsed());
        }
        let mut gbm = try_gbm_present(
            &card,
            crtc,
            &mut renderer,
            (width, height),
            Fourcc::Argb8888,
        )
        .expect("zero-copy present");
        assert!(renderer.supports_direct_copy(&target, &gbm.textures[0]));
        let mut direct = Vec::new();
        for i in 0..40 {
            let start = std::time::Instant::now();
            renderer
                .copy_image_full(&target, &mut gbm.textures[i % BUFFERS], 250_000_000)
                .unwrap();
            direct.push(start.elapsed());
        }
        readback.sort();
        direct.sort();
        eprintln!(
            "present cost: readback median {:?}, zero-copy median {:?} max {:?}",
            readback[20], direct[20], direct[39]
        );
        for framebuffer in gbm.framebuffers {
            let _ = card.destroy_framebuffer(framebuffer);
        }
    }
}
