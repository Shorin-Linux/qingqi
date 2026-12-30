//! Drawing with Vulkan. The driver is opened directly: the usual loader would bring in every other
//! card's driver and wake a sleeping one.

use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};

use ash::khr::{surface, swapchain, wayland_surface};
use ash::vk;

use crate::paint::{Kind, Painter, Pixels, Quad};

type R<T> = Result<T, String>;
fn e(w: &'static str) -> impl Fn(vk::Result) -> String { move |r| format!("{w}: {r}") }

/// A picture of its own, which one it is, and what binds it.
struct Own { id: u32, w: u32, h: u32, solid: bool, texture: Texture, pool: vk::DescriptorPool, set: vk::DescriptorSet }

struct Texture { age: u32, image: vk::Image, view: vk::ImageView, memory: vk::DeviceMemory, at: *mut u8, pitch: usize }

pub struct Gpu {
    _entry: ash::Entry,
    lib: *mut c_void,
    instance: ash::Instance,
    card: vk::PhysicalDevice,
    /// The most pixels to a side of a texture.
    side: u32,
    device: ash::Device,
    queue: vk::Queue,
    surfaces: surface::Instance,
    surface: vk::SurfaceKHR,
    swap: swapchain::Device,
    chain: vk::SwapchainKHR,
    views: Vec<vk::ImageView>,
    images: Vec<vk::Image>,
    /// One per image: the screen may still wait on it when the next frame starts.
    drawn: Vec<vk::Semaphore>,
    ready: vk::Semaphore,
    fence: vk::Fence,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    sets: vk::DescriptorSetLayout,
    set_pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    sampler: vk::Sampler,
    /// For pictures that aren't shown at their own size.
    smooth: vk::Sampler,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    /// The one that takes the corners off, once there are any to take off.
    cut: vk::Pipeline,
    buffer: (vk::Buffer, vk::DeviceMemory, *mut u8, usize),
    textures: Vec<Texture>,
    apart: Vec<Own>,
    /// Those the card hasn't seen yet.
    fresh: Vec<vk::Image>,
    pub size: (u32, u32),
}
// SAFETY: made on one thread, then used on another, never on both at once.
unsafe impl Send for Gpu {}

/// A card by the number of one of its device files, and the library of its driver. Without a number from the compositor there has to be only one card:
/// what another card has drawn may be black there, while drawing with the CPU is right everywhere.
fn driver(sys: &Path, card: Option<u64>) -> R<(u64, &'static CStr)> {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok();
    let card = match card {
        Some(c) => c,
        None => {
            let all: Vec<_> = std::fs::read_dir(sys.join("class/drm")).map_err(|e| e.to_string())?.flatten().filter(|d| d.file_name().to_string_lossy().starts_with("renderD")).collect();
            let [one] = &all[..] else { return Err(format!("{} cards, and the compositor doesn't say which is its own", all.len())); };
            read(one.path().join("dev")).and_then(|s| { let (a, b) = s.trim().split_once(':')?; Some(libc::makedev(a.parse().ok()?, b.parse().ok()?)) }).ok_or("a card without a number")?
        }
    };
    let at = format!("{}:{}", libc::major(card), libc::minor(card));
    match read(sys.join("dev/char").join(&at).join("device/vendor")).as_deref().map(str::trim) {
        Some("0x1002") => Ok((card, c"libvulkan_radeon.so")),
        Some("0x8086") => Ok((card, c"libvulkan_intel.so")),
        Some("0x10de") => Ok((card, c"libGLX_nvidia.so.0")),
        v => Err(format!("no driver for {at} ({})", v.unwrap_or("unknown"))),
    }
}

/// Whether a driver's card has this number, be it that of the file for drawing only or of the one for screens too.
fn is_card(d: &vk::PhysicalDeviceDrmPropertiesEXT, card: u64) -> bool {
    let n = (libc::major(card) as i64, libc::minor(card) as i64);
    d.has_render == vk::TRUE && (d.render_major, d.render_minor) == n || d.has_primary == vk::TRUE && (d.primary_major, d.primary_minor) == n
}

impl Gpu {
    /// `display` and `surface` are libwayland's own pointers, and must outlive this. `cuts` says whether corners are to be taken off soon.
    /// `card` is the one the compositor draws with, if it says so: the only one whose pictures it surely can read.
    /// # Safety
    /// Both have to be live, and nothing else may attach buffers to the surface while this presents.
    pub unsafe fn new(display: *mut c_void, wl_surface: *mut c_void, card: Option<u64>, cuts: bool) -> R<Self> {
        unsafe {
            let (number, lib) = driver(Path::new("/sys"), card)?;
            let h = libc::dlopen(lib.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if h.is_null() { return Err(format!("{lib:?} didn't open")); }
            let sym = |n: &CStr| libc::dlsym(h, n.as_ptr());
            // Drivers speak an older dialect until told the loader's version.
            let v = sym(c"vk_icdNegotiateLoaderICDInterfaceVersion");
            if !v.is_null() { let f: unsafe extern "system" fn(*mut u32) -> vk::Result = std::mem::transmute(v); let mut n = 5; if f(&mut n) != vk::Result::SUCCESS { return Err("the driver is too old".into()); } }
            let get = sym(c"vk_icdGetInstanceProcAddr");
            if get.is_null() { return Err("not a driver".into()); }
            let entry = ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr: std::mem::transmute::<*mut c_void, vk::PFN_vkGetInstanceProcAddr>(get) });
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
            let names = [surface::NAME.as_ptr(), wayland_surface::NAME.as_ptr()];
            let instance = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&names), None).map_err(e("instance"))?;
            // There may be two that share a driver.
            let card = instance.enumerate_physical_devices().map_err(e("cards"))?.into_iter().find(|c| {
                let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
                instance.get_physical_device_properties2(*c, &mut vk::PhysicalDeviceProperties2::default().push_next(&mut drm));
                is_card(&drm, number)
            }).ok_or("the driver doesn't know the compositor's card")?;
            let family = instance.get_physical_device_queue_family_properties(card).iter().position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS)).ok_or("no queue")? as u32;
            let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.0])];
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true);
            let names = [swapchain::NAME.as_ptr()];
            let device = instance.create_device(card, &vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&names).push_next(&mut f13), None).map_err(e("device"))?;
            let queue = device.get_device_queue(family, 0);
            let surfaces = surface::Instance::new(&entry, &instance);
            let surface = wayland_surface::Instance::new(&entry, &instance).create_wayland_surface(&vk::WaylandSurfaceCreateInfoKHR::default().display(display).surface(wl_surface), None).map_err(e("surface"))?;
            let swap = swapchain::Device::new(&instance, &device);
            let pool = device.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None).map_err(e("pool"))?;
            let cmd = device.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1)).map_err(e("commands"))?[0];
            let sampler = device.create_sampler(&vk::SamplerCreateInfo::default(), None).map_err(e("sampler"))?;
            let smooth = device.create_sampler(&vk::SamplerCreateInfo::default().mag_filter(vk::Filter::LINEAR).min_filter(vk::Filter::LINEAR).address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE).address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE), None).map_err(e("sampler"))?;
            let bind = [0, 1].map(|b| vk::DescriptorSetLayoutBinding::default().binding(b).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(1).stage_flags(vk::ShaderStageFlags::FRAGMENT));
            let sets = device.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bind), None).map_err(e("sets"))?;
            let (set_pool, set) = descriptors(&device, sets)?;
            let layouts = [sets];
            let push = [vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::VERTEX, offset: 0, size: 12 }];
            let layout = device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&push), None).map_err(e("layout"))?;
            let (pipeline, cut) = (pipeline(&device, layout, false)?, if cuts { pipeline(&device, layout, true)? } else { vk::Pipeline::null() });
            // The first frame makes the swapchain. From then on, the compositor may take a buffer of the CPU's for an error,
            // and those keep coming while this runs on its own thread.
            Ok(Gpu {
                _entry: entry, lib: h, side: instance.get_physical_device_properties(card).limits.max_image_dimension2_d, instance, card, queue, surfaces, surface, swap, chain: vk::SwapchainKHR::null(), views: vec![], images: vec![], drawn: vec![],
                ready: device.create_semaphore(&Default::default(), None).map_err(e("semaphore"))?, fence: device.create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None).map_err(e("fence"))?,
                pool, cmd, sets, set_pool, set, sampler, smooth, layout, pipeline, cut, buffer: (vk::Buffer::null(), vk::DeviceMemory::null(), std::ptr::null_mut(), 0), textures: vec![], apart: vec![], fresh: vec![], size: (0, 0), device,
            })
        }
    }

    unsafe fn memory(&self, need: vk::MemoryRequirements) -> R<(vk::DeviceMemory, *mut u8)> {
        unsafe {
            let all = self.instance.get_physical_device_memory_properties(self.card);
            let want = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let i = (0..all.memory_type_count).find(|&i| need.memory_type_bits >> i & 1 == 1 && all.memory_types[i as usize].property_flags.contains(want)).ok_or("no memory")?;
            let m = self.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(need.size).memory_type_index(i), None).map_err(e("memory"))?;
            Ok((m, self.device.map_memory(m, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()).map_err(e("map"))?.cast()))
        }
    }

    pub fn resize(&mut self, size: (u32, u32)) -> R<()> {
        // SAFETY: the card is idle before anything it used goes away.
        unsafe {
            self.device.device_wait_idle().map_err(e("wait"))?;
            let caps = self.surfaces.get_physical_device_surface_capabilities(self.card, self.surface).map_err(e("caps"))?;
            let alpha = if caps.supported_composite_alpha.contains(vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED) { vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED } else { vk::CompositeAlphaFlagsKHR::OPAQUE };
            let old = self.chain;
            self.chain = self.swap.create_swapchain(&vk::SwapchainCreateInfoKHR::default().surface(self.surface).min_image_count(caps.min_image_count.max(3).min(if caps.max_image_count == 0 { u32::MAX } else { caps.max_image_count }))
                .image_format(vk::Format::B8G8R8A8_UNORM).image_extent(vk::Extent2D { width: size.0, height: size.1 }).image_array_layers(1).image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
                .pre_transform(vk::SurfaceTransformFlagsKHR::IDENTITY).composite_alpha(alpha).present_mode(vk::PresentModeKHR::FIFO).clipped(true).old_swapchain(old), None).map_err(e("swapchain"))?;
            self.drop_images();
            self.swap.destroy_swapchain(old, None);
            self.images = self.swap.get_swapchain_images(self.chain).map_err(e("images"))?;
            for &i in &self.images {
                self.views.push(self.device.create_image_view(&vk::ImageViewCreateInfo::default().image(i).view_type(vk::ImageViewType::TYPE_2D).format(vk::Format::B8G8R8A8_UNORM).subresource_range(WHOLE), None).map_err(e("view"))?);
                self.drawn.push(self.device.create_semaphore(&Default::default(), None).map_err(e("semaphore"))?);
            }
            self.size = size;
            Ok(())
        }
    }
    unsafe fn drop_images(&mut self) { unsafe { for v in self.views.drain(..) { self.device.destroy_image_view(v, None); } for s in self.drawn.drain(..) { self.device.destroy_semaphore(s, None); } } }

    unsafe fn drop_texture(&self, t: Texture) { unsafe { let d = &self.device; d.destroy_image_view(t.view, None); d.destroy_image(t.image, None); d.free_memory(t.memory, None); } }
    unsafe fn drop_textures(&mut self) {
        unsafe {
            for t in std::mem::take(&mut self.textures) { self.drop_texture(t); }
            for o in std::mem::take(&mut self.apart) { self.drop_own(o); }
            self.fresh.clear();
        }
    }
    unsafe fn drop_own(&self, o: Own) { unsafe { self.device.destroy_descriptor_pool(o.pool, None); self.drop_texture(o.texture); } }

    /// Has what these pictures show in textures of their own. The card has to be done with the last frame.
    unsafe fn load(&mut self, all: &[std::rc::Rc<Pixels>]) -> R<()> {
        unsafe {
            // The CPU can still draw those.
            if all.iter().any(|p| p.w.max(p.h) > self.side) { return Err("a picture is too large".into()); }
            for p in all {
                let solid = p.apart.is_some_and(|a| a.solid);
                if self.apart.iter().any(|o| o.id == p.id) { continue; }
                // The next frame of a film takes the place of the last one.
                let i = match self.apart.iter().position(|o| (o.w, o.h, o.solid) == (p.w, p.h, solid) && !all.iter().any(|p| p.id == o.id)) {
                    Some(i) => i,
                    None => {
                        let texture = self.texture((p.w, p.h), 4, 0, solid)?;
                        self.fresh.push(texture.image);
                        let (pool, set) = match descriptors(&self.device, self.sets) { Ok(s) => s, Err(x) => { self.drop_texture(texture); return Err(x); } };
                        self.bind(set, 0, self.textures[0].view, self.sampler);
                        self.bind(set, 1, texture.view, self.smooth);
                        self.apart.push(Own { id: 0, w: p.w, h: p.h, solid, texture, pool, set });
                        self.apart.len() - 1
                    }
                };
                self.apart[i].id = p.id;
                let t = &self.apart[i].texture;
                for y in 0..p.h as usize { let r = p.row(y); std::ptr::copy_nonoverlapping(r.as_ptr(), t.at.add(y * t.pitch), r.len()); }
            }
            let (keep, gone) = std::mem::take(&mut self.apart).into_iter().partition(|o| all.iter().any(|p| p.id == o.id));
            self.apart = keep;
            for o in gone { self.drop_own(o); }
            Ok(())
        }
    }
    unsafe fn bind(&self, set: vk::DescriptorSet, at: u32, view: vk::ImageView, sampler: vk::Sampler) {
        let info = [vk::DescriptorImageInfo { sampler, image_view: view, image_layout: vk::ImageLayout::GENERAL }];
        unsafe { self.device.update_descriptor_sets(&[vk::WriteDescriptorSet::default().dst_set(set).dst_binding(at).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(&info)], &[]); }
    }

    unsafe fn texture(&self, (w, h): (u32, u32), bytes: usize, age: u32, solid: bool) -> R<Texture> {
        unsafe {
            let format = if bytes == 1 { vk::Format::R8_UNORM } else { vk::Format::B8G8R8A8_UNORM };
            let image = self.device.create_image(&vk::ImageCreateInfo::default().image_type(vk::ImageType::TYPE_2D).format(format).extent(vk::Extent3D { width: w, height: h, depth: 1 }).mip_levels(1).array_layers(1).samples(vk::SampleCountFlags::TYPE_1).tiling(vk::ImageTiling::LINEAR).usage(vk::ImageUsageFlags::SAMPLED).initial_layout(vk::ImageLayout::PREINITIALIZED), None).map_err(e("image"))?;
            let (memory, at) = self.memory(self.device.get_image_memory_requirements(image))?;
            self.device.bind_image_memory(image, memory, 0).map_err(e("bind"))?;
            let l = self.device.get_image_subresource_layout(image, vk::ImageSubresource { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 });
            let view = self.device.create_image_view(&vk::ImageViewCreateInfo::default().image(image).view_type(vk::ImageViewType::TYPE_2D).format(format).components(vk::ComponentMapping { a: if solid { vk::ComponentSwizzle::ONE } else { vk::ComponentSwizzle::IDENTITY }, ..Default::default() }).subresource_range(WHOLE), None).map_err(e("view"))?;
            Ok(Texture { age, image, view, memory, at: at.add(l.offset as usize), pitch: l.row_pitch as usize })
        }
    }

    /// Draws and shows a frame. `false` means the window's size no longer fits: resize, then draw again.
    pub fn draw(&mut self, p: &mut Painter) -> R<bool> {
        // SAFETY: the fence shows the card is done with the last frame's buffer, textures and commands.
        unsafe {
            let d = self.device.clone();
            d.wait_for_fences(&[self.fence], true, u64::MAX).map_err(e("fence"))?;
            if self.textures.iter().zip([&p.masks, &p.pictures]).any(|(t, a)| t.age != a.age) {
                d.device_wait_idle().map_err(e("wait"))?;
                self.drop_textures();
            }
            if self.textures.is_empty() {
                for a in [&p.masks, &p.pictures] { let t = self.texture((a.size, a.size), a.bytes, a.age, false)?; self.fresh.push(t.image); self.textures.push(t); }
                for (i, t) in self.textures.iter().enumerate() { self.bind(self.set, i as u32, t.view, self.sampler); }
                (p.masks.dirty, p.pictures.dirty) = ((0, p.masks.size), (0, p.pictures.size));
            }
            for (t, a) in self.textures.iter().zip([&mut p.masks, &mut p.pictures]) {
                let row = a.size as usize * a.bytes;
                for y in a.dirty.0 as usize..a.dirty.1 as usize { std::ptr::copy_nonoverlapping(a.data[y * row..].as_ptr(), t.at.add(y * t.pitch), row); }
                a.dirty = (a.size, 0);
            }
            self.load(&p.apart)?;
            let bytes = std::mem::size_of_val(&p.quads[..]);
            if bytes > self.buffer.3 {
                d.destroy_buffer(self.buffer.0, None);
                d.free_memory(self.buffer.1, None);
                let n = bytes.next_power_of_two().max(65536);
                let b = d.create_buffer(&vk::BufferCreateInfo::default().size(n as u64).usage(vk::BufferUsageFlags::VERTEX_BUFFER), None).map_err(e("buffer"))?;
                let (m, at) = self.memory(d.get_buffer_memory_requirements(b))?;
                d.bind_buffer_memory(b, m, 0).map_err(e("bind"))?;
                self.buffer = (b, m, at, n);
            }
            std::ptr::copy_nonoverlapping(p.quads.as_ptr().cast(), self.buffer.2, bytes);
            let i = match self.swap.acquire_next_image(self.chain, u64::MAX, self.ready, vk::Fence::null()) { Ok((i, _)) => i, Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => return Ok(false), Err(x) => return Err(e("acquire")(x)) };
            d.reset_fences(&[self.fence]).map_err(e("fence"))?;
            d.begin_command_buffer(self.cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT)).map_err(e("begin"))?;
            let move_to = |image, from, to, a, b| vk::ImageMemoryBarrier::default().image(image).old_layout(from).new_layout(to).src_access_mask(a).dst_access_mask(b).src_queue_family_index(vk::QUEUE_FAMILY_IGNORED).dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED).subresource_range(WHOLE);
            let (none, write) = (vk::AccessFlags::empty(), vk::AccessFlags::COLOR_ATTACHMENT_WRITE);
            let out = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT;
            if !self.fresh.is_empty() {
                let v: Vec<_> = self.fresh.drain(..).map(|i| move_to(i, vk::ImageLayout::PREINITIALIZED, vk::ImageLayout::GENERAL, vk::AccessFlags::HOST_WRITE, vk::AccessFlags::SHADER_READ)).collect();
                d.cmd_pipeline_barrier(self.cmd, vk::PipelineStageFlags::HOST, vk::PipelineStageFlags::FRAGMENT_SHADER, Default::default(), &[], &[], &v);
            }
            d.cmd_pipeline_barrier(self.cmd, out, out, Default::default(), &[], &[], &[move_to(self.images[i as usize], vk::ImageLayout::UNDEFINED, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, none, write)]);
            let area = vk::Rect2D { offset: Default::default(), extent: vk::Extent2D { width: self.size.0, height: self.size.1 } };
            let to = [vk::RenderingAttachmentInfo::default().image_view(self.views[i as usize]).image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL).load_op(vk::AttachmentLoadOp::CLEAR).store_op(vk::AttachmentStoreOp::STORE)];
            d.cmd_begin_rendering(self.cmd, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&to));
            d.cmd_bind_pipeline(self.cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            d.cmd_bind_descriptor_sets(self.cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]);
            let (w, h) = (self.size.0 as f32, self.size.1 as f32);
            d.cmd_set_viewport(self.cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: w, height: h, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_set_scissor(self.cmd, 0, &[area]);
            d.cmd_push_constants(self.cmd, self.layout, vk::ShaderStageFlags::VERTEX, 0, &[w, h, crate::design::get().smoothing].map(f32::to_ne_bytes).concat());
            if !p.quads.is_empty() { d.cmd_bind_vertex_buffers(self.cmd, 0, &[self.buffer.0], &[0]); 
                // Everything up to the next picture of its own goes at once.
                let (mut from, mut now) = (0, 0);
                // The corners come last of all.
                let end = p.quads.iter().rposition(|q| q.kind != Kind::Cut).map_or(0, |i| i + 1);
                while from < end {
                    let own = p.quads[from].apart;
                    let to = p.quads[from..end].iter().position(|q| q.apart != own).map_or(end, |n| from + n);
                    let set = if own == 0 { Some(self.set) } else { self.apart.iter().find(|o| o.id == own).map(|o| o.set) };
                    if let Some(s) = set {
                        if now != own { d.cmd_bind_descriptor_sets(self.cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[s], &[]); now = own; }
                        d.cmd_draw(self.cmd, 4, (to - from) as u32, 0, from as u32);
                    }
                    from = to;
                }
                if end < p.quads.len() {
                    if self.cut == vk::Pipeline::null() { self.cut = pipeline(&d, self.layout, true)?; }
                    d.cmd_bind_pipeline(self.cmd, vk::PipelineBindPoint::GRAPHICS, self.cut);
                    if now != 0 { d.cmd_bind_descriptor_sets(self.cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]); }
                    d.cmd_draw(self.cmd, 4, (p.quads.len() - end) as u32, 0, end as u32);
                }
            }
            d.cmd_end_rendering(self.cmd);
            d.cmd_pipeline_barrier(self.cmd, out, vk::PipelineStageFlags::BOTTOM_OF_PIPE, Default::default(), &[], &[], &[move_to(self.images[i as usize], vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR, write, none)]);
            d.end_command_buffer(self.cmd).map_err(e("end"))?;
            let (wait, cmds, done) = ([self.ready], [self.cmd], [self.drawn[i as usize]]);
            d.queue_submit(self.queue, &[vk::SubmitInfo::default().wait_semaphores(&wait).wait_dst_stage_mask(&[out]).command_buffers(&cmds).signal_semaphores(&done)], self.fence).map_err(e("submit"))?;
            match self.swap.queue_present(self.queue, &vk::PresentInfoKHR::default().wait_semaphores(&done).swapchains(&[self.chain]).image_indices(&[i])) { Ok(_) => Ok(true), Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Ok(false), Err(x) => Err(e("present")(x)) }
        }
    }
}

/// Room for the two textures a picture is drawn with. Each has its own, so there can be any number of them.
unsafe fn descriptors(d: &ash::Device, layout: vk::DescriptorSetLayout) -> R<(vk::DescriptorPool, vk::DescriptorSet)> {
    unsafe {
        let (sizes, layouts) = ([vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 2 }], [layout]);
        let pool = d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None).map_err(e("set pool"))?;
        match d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts)) { Ok(s) => Ok((pool, s[0])), Err(x) => { d.destroy_descriptor_pool(pool, None); Err(e("set")(x)) } }
    }
}
const WHOLE: vk::ImageSubresourceRange = vk::ImageSubresourceRange { aspect_mask: vk::ImageAspectFlags::COLOR, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1 };

/// `cut`: what it draws is how much stays of what's there.
unsafe fn pipeline(d: &ash::Device, layout: vk::PipelineLayout, cut: bool) -> R<vk::Pipeline> {
    unsafe {
        let load = |b: &[u8]| { let w: Vec<u32> = b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect(); d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&w), None).map_err(e("shader")) };
        let (v, f) = (load(include_bytes!("../shaders/vert.spv"))?, load(include_bytes!("../shaders/frag.spv"))?);
        let stages = [(vk::ShaderStageFlags::VERTEX, v), (vk::ShaderStageFlags::FRAGMENT, f)].map(|(s, m)| vk::PipelineShaderStageCreateInfo::default().stage(s).module(m).name(c"main"));
        let binding = [vk::VertexInputBindingDescription { binding: 0, stride: size_of::<Quad>() as u32, input_rate: vk::VertexInputRate::INSTANCE }];
        let four = vk::Format::R32G32B32A32_SFLOAT;
        let attrs = [(four, 0), (four, 16), (four, 32), (vk::Format::R8G8B8A8_UNORM, 48), (vk::Format::R32G32_SFLOAT, 52), (vk::Format::R32_UINT, 60)];
        let attrs: Vec<_> = attrs.iter().enumerate().map(|(i, a)| vk::VertexInputAttributeDescription { location: i as u32, binding: 0, format: a.0, offset: a.1 }).collect();
        let input = vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(&binding).vertex_attribute_descriptions(&attrs);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
        let view = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.0);
        let samples = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let (one, inv) = if cut { (vk::BlendFactor::ZERO, vk::BlendFactor::SRC_ALPHA) } else { (vk::BlendFactor::ONE, vk::BlendFactor::ONE_MINUS_SRC_ALPHA) };
        let blend = [vk::PipelineColorBlendAttachmentState::default().blend_enable(true).src_color_blend_factor(one).dst_color_blend_factor(inv).src_alpha_blend_factor(one).dst_alpha_blend_factor(inv).color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend);
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
        let formats = [vk::Format::B8G8R8A8_UNORM];
        let mut to = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let r = d.create_graphics_pipelines(vk::PipelineCache::null(), &[vk::GraphicsPipelineCreateInfo::default().stages(&stages).vertex_input_state(&input).input_assembly_state(&assembly).viewport_state(&view).rasterization_state(&raster).multisample_state(&samples).color_blend_state(&blend).dynamic_state(&dynamic).layout(layout).push_next(&mut to)], None);
        d.destroy_shader_module(v, None);
        d.destroy_shader_module(f, None);
        Ok(r.map_err(|x| e("pipeline")(x.1))?[0])
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: everything is made in `new` or replaced whole, and the card is idle.
        unsafe {
            self.device.device_wait_idle().ok();
            self.drop_images();
            self.drop_textures();
            let d = &self.device;
            d.destroy_buffer(self.buffer.0, None);
            d.free_memory(self.buffer.1, None);
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline(self.cut, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.set_pool, None);
            d.destroy_descriptor_set_layout(self.sets, None);
            d.destroy_sampler(self.sampler, None);
            d.destroy_sampler(self.smooth, None);
            d.destroy_command_pool(self.pool, None);
            d.destroy_semaphore(self.ready, None);
            d.destroy_fence(self.fence, None);
            self.swap.destroy_swapchain(self.chain, None);
            d.destroy_device(None);
            self.surfaces.destroy_surface(self.surface, None);
            self.instance.destroy_instance(None);
            // Its threads are gone by now, so the driver itself can go too.
            libc::dlclose(self.lib);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A /sys with these cards: the number of the file for screens, of the one for drawing, and who made it.
    fn sys(cards: &[(u32, u32, &str)]) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("class/drm/card0-HDMI-A-1")).unwrap();
        for (screens, draws, vendor) in cards {
            for (n, name) in [(screens, format!("card{screens}")), (draws, format!("renderD{draws}"))] {
                let (c, d) = (t.path().join("class/drm").join(name), t.path().join(format!("dev/char/226:{n}/device")));
                std::fs::create_dir_all(&c).unwrap();
                std::fs::create_dir_all(&d).unwrap();
                std::fs::write(c.join("dev"), format!("226:{n}\n")).unwrap();
                std::fs::write(d.join("vendor"), format!("{vendor}\n")).unwrap();
            }
        }
        t
    }

    #[test]
    fn the_compositors_card_is_the_one() {
        let two = sys(&[(1, 128, "0x1002"), (0, 129, "0x10de")]);
        let of = |t: &tempfile::TempDir, n: Option<u32>| driver(t.path(), n.map(|n| libc::makedev(226, n))).map(|(c, l)| (libc::minor(c), l.to_str().unwrap())).ok();
        assert_eq!([128, 1, 129, 0].map(|n| of(&two, Some(n))), [Some((128, "libvulkan_radeon.so")), Some((1, "libvulkan_radeon.so")), Some((129, "libGLX_nvidia.so.0")), Some((0, "libGLX_nvidia.so.0"))]);
        // One that isn't there, and nothing said: no guessing.
        assert_eq!([Some(130), None].map(|n| of(&two, n)), [None, None]);
        assert_eq!(of(&sys(&[(0, 128, "0x8086")]), None), Some((128, "libvulkan_intel.so")));
        // A virtual machine's, no card at all, and no /sys.
        let odd = sys(&[(0, 128, "0x1af4")]);
        assert_eq!([of(&odd, None), of(&odd, Some(128)), of(&sys(&[]), None)], [None, None, None]);
        assert!(driver(Path::new("/nonexistent"), None).is_err() && driver(Path::new("/nonexistent"), Some(libc::makedev(226, 128))).is_err());
    }

    #[test]
    fn either_file_of_a_card_names_it() {
        let d = vk::PhysicalDeviceDrmPropertiesEXT { has_primary: vk::TRUE, has_render: vk::TRUE, primary_major: 226, primary_minor: 1, render_major: 226, render_minor: 128, ..Default::default() };
        assert_eq!([1, 128, 0, 129].map(|n| is_card(&d, libc::makedev(226, n))), [true, true, false, false]);
        // A driver that doesn't say leaves zeros.
        assert!(!is_card(&vk::PhysicalDeviceDrmPropertiesEXT::default(), 0));
    }
}
