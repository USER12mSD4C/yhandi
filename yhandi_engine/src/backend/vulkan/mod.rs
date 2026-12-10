pub mod pipeline;
pub mod swapchain;

use ash::khr::surface;
use ash::{vk, Device, Entry, Instance};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::collections::HashMap;
use std::ffi::CString;
use gpu_allocator::vulkan::{
    AllocationCreateDesc, AllocationScheme, Allocator, AllocatorCreateDesc,
};
use gpu_allocator::MemoryLocation;

use pipeline::UiPipeline;
use swapchain::Swapchain;
use crate::backend::{ImageAtlas, RenderBackend};
use crate::text::{self, FontAtlas, GlyphMap};
use crate::ui::{FontType, TextMeasurer, UiCanvas, UiImage, UiPrimitive};
use crate::EngineMode;

const MAX_FRAMES_IN_FLIGHT: usize = 2;
const MAX_UI_PRIMITIVES: usize = 16000;

pub struct VulkanBackend {
    _entry: Entry,
    instance: Instance,
    surface_loader: surface::Instance,
    surface: vk::SurfaceKHR,
    physical_device: vk::PhysicalDevice,
    device: Device,
    graphics_queue: vk::Queue,
    _graphics_queue_family: u32,
    swapchain: Swapchain,
    pipeline: UiPipeline,
    allocator: Option<Allocator>,
    ui_buffer: vk::Buffer,
    ui_allocation: Option<gpu_allocator::vulkan::Allocation>,
    font_image: vk::Image,
    font_allocation: Option<gpu_allocator::vulkan::Allocation>,
    font_image_view: vk::ImageView,
    font_sampler: vk::Sampler,
    ui_image: vk::Image,
    ui_image_allocation: Option<gpu_allocator::vulkan::Allocation>,
    ui_image_view: vk::ImageView,
    sans_font: fontdue::Font,
    mono_font: fontdue::Font,
    fallback_fonts: Vec<fontdue::Font>,
    /// Edge of the uploaded font atlas, for UV normalisation.
    font_atlas_size: f32,
    glyphs: GlyphMap,
    image_atlas: ImageAtlas,
    mode: EngineMode,
    descriptor_pool: vk::DescriptorPool,
    descriptor_set: vk::DescriptorSet,
    command_pool: vk::CommandPool,
    command_buffers: Vec<vk::CommandBuffer>,
    image_available_semaphores: Vec<vk::Semaphore>,
    render_finished_semaphores: Vec<vk::Semaphore>,
    in_flight_fences: Vec<vk::Fence>,
    current_frame: usize,
    metrics_cache: HashMap<(u32, u64, FontType), fontdue::Metrics>,
    /// Last generation uploaded per image id (video frames change every frame).
    image_generations: HashMap<u32, u64>,
}

impl VulkanBackend {
    pub fn init(
        window: &winit::window::Window,
        mode: EngineMode,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let entry = unsafe { Entry::load()? };
        let app_name = CString::new("yhandi App")?;
        let engine_name = CString::new("yhandi Engine")?;
        let app_info = vk::ApplicationInfo::default()
            .application_name(&app_name)
            .application_version(vk::make_api_version(0, 1, 0, 0))
            .engine_name(&engine_name)
            .engine_version(vk::make_api_version(0, 1, 0, 0))
            .api_version(vk::API_VERSION_1_3);

        let extensions =
            ash_window::enumerate_required_extensions(window.display_handle()?.as_raw())?.to_vec();
        let create_info = vk::InstanceCreateInfo::default()
            .application_info(&app_info)
            .enabled_extension_names(&extensions);
        let instance = unsafe { entry.create_instance(&create_info, None)? };

        let surface_loader = surface::Instance::new(&entry, &instance);
        let surface = unsafe {
            ash_window::create_surface(
                &entry,
                &instance,
                window.display_handle()?.as_raw(),
                window.window_handle()?.as_raw(),
                None,
            )?
        };

        let physical_devices = unsafe { instance.enumerate_physical_devices()? };
        let mut chosen_gpu = None;
        let mut graphics_family_idx = None;
        for pd in physical_devices {
            let props = unsafe { instance.get_physical_device_properties(pd) };
            let queue_properties =
                unsafe { instance.get_physical_device_queue_family_properties(pd) };
            let mut has_graphics = false;
            let mut has_present = false;
            let mut temp_idx = 0;
            for (idx, q_prop) in queue_properties.iter().enumerate() {
                let supports_graphics = q_prop.queue_flags.contains(vk::QueueFlags::GRAPHICS);
                let supports_present = unsafe {
                    surface_loader.get_physical_device_surface_support(pd, idx as u32, surface)?
                };
                if supports_graphics && supports_present {
                    has_graphics = true;
                    has_present = true;
                    temp_idx = idx as u32;
                    break;
                }
            }
            if has_graphics && has_present {
                chosen_gpu = Some((pd, props));
                graphics_family_idx = Some(temp_idx);
                if props.device_type == vk::PhysicalDeviceType::DISCRETE_GPU {
                    break;
                }
            }
        }

        let (physical_device, _gpu_props) = chosen_gpu.ok_or("No suitable GPU found")?;
        let graphics_queue_family = graphics_family_idx.ok_or("Graphics queue family not found")?;

        let queue_priorities = [1.0f32];
        let queue_create_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(graphics_queue_family)
            .queue_priorities(&queue_priorities);

        let device_extensions = [ash::khr::swapchain::NAME.as_ptr()];
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true);
        let mut device_features = vk::PhysicalDeviceFeatures2::default().push_next(&mut features13);
        let device_create_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(std::slice::from_ref(&queue_create_info))
            .enabled_extension_names(&device_extensions)
            .push_next(&mut device_features);

        let device = unsafe { instance.create_device(physical_device, &device_create_info, None)? };
        let graphics_queue = unsafe { device.get_device_queue(graphics_queue_family, 0) };

        let size = window.inner_size();
        let swapchain = Swapchain::new(
            &instance,
            &device,
            physical_device,
            &surface_loader,
            surface,
            size.width,
            size.height,
            mode,
        )?;

        let pipeline = UiPipeline::new(&device, swapchain.format)?;

        let allocator = Allocator::new(&AllocatorCreateDesc {
            instance: instance.clone(),
            device: device.clone(),
            physical_device,
            debug_settings: Default::default(),
            buffer_device_address: false,
            allocation_sizes: Default::default(),
        })?;

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(graphics_queue_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = unsafe { device.create_command_pool(&pool_info, None)? };

        let mut allocator = allocator;
        let mut font_atlas = FontAtlas::load_system();
        let font_atlas_data = font_atlas.take_data();
        let atlas_width = font_atlas.width;
        let atlas_height = font_atlas.height;
        let glyphs = font_atlas.glyphs.clone();
        let sans_font = font_atlas.sans;
        let mono_font = font_atlas.mono;
        let fallback_fonts = font_atlas.fallbacks;

        let font_atlas_size = font_atlas_data.len() as u64;
        let staging_buffer_info = vk::BufferCreateInfo::default()
            .size(font_atlas_size)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let staging_buffer = unsafe { device.create_buffer(&staging_buffer_info, None)? };
        let staging_requirements = unsafe { device.get_buffer_memory_requirements(staging_buffer) };
        let mut staging_allocation = allocator.allocate(&AllocationCreateDesc {
            name: "Staging Buffer",
            requirements: staging_requirements,
            location: MemoryLocation::CpuToGpu,
            linear: true,
            allocation_scheme: AllocationScheme::GpuAllocatorManaged,
        })?;

        unsafe {
            device.bind_buffer_memory(
                staging_buffer,
                staging_allocation.memory(),
                staging_allocation.offset(),
            )?;
            let mapped_slice = staging_allocation
                .mapped_slice_mut()
                .ok_or("Staging mapping failed")?;
            mapped_slice[..font_atlas_data.len()].copy_from_slice(&font_atlas_data);
        }

        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8_UNORM)
            .extent(vk::Extent3D {
                width: atlas_width,
                height: atlas_height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let font_image = unsafe { device.create_image(&image_info, None)? };
        let image_requirements = unsafe { device.get_image_memory_requirements(font_image) };
        let font_allocation = allocator.allocate(&AllocationCreateDesc {
            name: "yhandi Font Image",
            requirements: image_requirements,
            location: MemoryLocation::GpuOnly,
            linear: false,
            allocation_scheme: AllocationScheme::GpuAllocatorManaged,
        })?;
        unsafe {
            device.bind_image_memory(
                font_image,
                font_allocation.memory(),
                font_allocation.offset(),
            )?;
        }

        unsafe {
            let cmd_alloc_info = vk::CommandBufferAllocateInfo::default()
                .command_pool(command_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            let temp_cmd_buf = device.allocate_command_buffers(&cmd_alloc_info)?[0];
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            device.begin_command_buffer(temp_cmd_buf, &begin_info)?;

            let barrier1 = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::TOP_OF_PIPE)
                .src_access_mask(vk::AccessFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .image(font_image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            let dep_info1 = vk::DependencyInfo::default()
                .image_memory_barriers(std::slice::from_ref(&barrier1));
            device.cmd_pipeline_barrier2(temp_cmd_buf, &dep_info1);

            let copy_region = vk::BufferImageCopy::default()
                .buffer_offset(0)
                .buffer_row_length(0)
                .buffer_image_height(0)
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: atlas_width,
                    height: atlas_height,
                    depth: 1,
                });
            device.cmd_copy_buffer_to_image(
                temp_cmd_buf,
                staging_buffer,
                font_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                std::slice::from_ref(&copy_region),
            );

            let barrier2 = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                .dst_access_mask(vk::AccessFlags2::SHADER_READ)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .image(font_image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            let dep_info2 = vk::DependencyInfo::default()
                .image_memory_barriers(std::slice::from_ref(&barrier2));
            device.cmd_pipeline_barrier2(temp_cmd_buf, &dep_info2);

            device.end_command_buffer(temp_cmd_buf)?;
            let submit_info =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&temp_cmd_buf));
            device.queue_submit(
                graphics_queue,
                std::slice::from_ref(&submit_info),
                vk::Fence::null(),
            )?;
            device.queue_wait_idle(graphics_queue)?;
            device.free_command_buffers(command_pool, std::slice::from_ref(&temp_cmd_buf));
            device.destroy_buffer(staging_buffer, None);
            allocator.free(staging_allocation)?;
        }

        let view_info = vk::ImageViewCreateInfo::default()
            .image(font_image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(vk::Format::R8_UNORM)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        let font_image_view = unsafe { device.create_image_view(&view_info, None)? };

        let sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .anisotropy_enable(false)
            .border_color(vk::BorderColor::FLOAT_TRANSPARENT_BLACK)
            .unnormalized_coordinates(false);
        let font_sampler = unsafe { device.create_sampler(&sampler_info, None)? };

        let ui_img_w = crate::backend::IMAGE_ATLAS_SIZE;
        let ui_img_h = crate::backend::IMAGE_ATLAS_SIZE;
        let ui_img_data = vec![0u8; (ui_img_w * ui_img_h * 4) as usize];
        let image_atlas = ImageAtlas::new(ui_img_w);

        let ui_img_size = ui_img_data.len() as u64;
        let ui_staging_buffer_info = vk::BufferCreateInfo::default()
            .size(ui_img_size)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let ui_staging_buffer = unsafe { device.create_buffer(&ui_staging_buffer_info, None)? };
        let ui_staging_requirements =
            unsafe { device.get_buffer_memory_requirements(ui_staging_buffer) };
        let mut ui_staging_allocation = allocator.allocate(&AllocationCreateDesc {
            name: "UI Image Staging Buffer",
            requirements: ui_staging_requirements,
            location: MemoryLocation::CpuToGpu,
            linear: true,
            allocation_scheme: AllocationScheme::GpuAllocatorManaged,
        })?;

        unsafe {
            device.bind_buffer_memory(
                ui_staging_buffer,
                ui_staging_allocation.memory(),
                ui_staging_allocation.offset(),
            )?;
            let mapped_slice = ui_staging_allocation
                .mapped_slice_mut()
                .ok_or("UI Image Staging mapping failed")?;
            mapped_slice[..ui_img_data.len()].copy_from_slice(&ui_img_data);
        }

        let ui_image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D {
                width: ui_img_w,
                height: ui_img_h,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let ui_image = unsafe { device.create_image(&ui_image_info, None)? };
        let ui_image_requirements = unsafe { device.get_image_memory_requirements(ui_image) };
        let ui_image_allocation = allocator.allocate(&AllocationCreateDesc {
            name: "yhandi UI Image",
            requirements: ui_image_requirements,
            location: MemoryLocation::GpuOnly,
            linear: false,
            allocation_scheme: AllocationScheme::GpuAllocatorManaged,
        })?;
        unsafe {
            device.bind_image_memory(
                ui_image,
                ui_image_allocation.memory(),
                ui_image_allocation.offset(),
            )?;
        }

        unsafe {
            let cmd_alloc_info = vk::CommandBufferAllocateInfo::default()
                .command_pool(command_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            let temp_cmd_buf = device.allocate_command_buffers(&cmd_alloc_info)?[0];
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            device.begin_command_buffer(temp_cmd_buf, &begin_info)?;

            let barrier1 = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::TOP_OF_PIPE)
                .src_access_mask(vk::AccessFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .image(ui_image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            let dep_info1 = vk::DependencyInfo::default()
                .image_memory_barriers(std::slice::from_ref(&barrier1));
            device.cmd_pipeline_barrier2(temp_cmd_buf, &dep_info1);

            let copy_region = vk::BufferImageCopy::default()
                .buffer_offset(0)
                .buffer_row_length(0)
                .buffer_image_height(0)
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: ui_img_w,
                    height: ui_img_h,
                    depth: 1,
                });
            device.cmd_copy_buffer_to_image(
                temp_cmd_buf,
                ui_staging_buffer,
                ui_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                std::slice::from_ref(&copy_region),
            );

            let barrier2 = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                .dst_access_mask(vk::AccessFlags2::SHADER_READ)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .image(ui_image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            let dep_info2 = vk::DependencyInfo::default()
                .image_memory_barriers(std::slice::from_ref(&barrier2));
            device.cmd_pipeline_barrier2(temp_cmd_buf, &dep_info2);

            device.end_command_buffer(temp_cmd_buf)?;
            let submit_info =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&temp_cmd_buf));
            device.queue_submit(
                graphics_queue,
                std::slice::from_ref(&submit_info),
                vk::Fence::null(),
            )?;
            device.queue_wait_idle(graphics_queue)?;
            device.free_command_buffers(command_pool, std::slice::from_ref(&temp_cmd_buf));
            device.destroy_buffer(ui_staging_buffer, None);
            allocator.free(ui_staging_allocation)?;
        }

        let ui_view_info = vk::ImageViewCreateInfo::default()
            .image(ui_image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        let ui_image_view = unsafe { device.create_image_view(&ui_view_info, None)? };

        let buffer_size = (std::mem::size_of::<UiPrimitive>() * MAX_UI_PRIMITIVES) as u64;
        let buffer_info = vk::BufferCreateInfo::default()
            .size(buffer_size)
            .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let ui_buffer = unsafe { device.create_buffer(&buffer_info, None)? };
        let requirements = unsafe { device.get_buffer_memory_requirements(ui_buffer) };
        let ui_allocation = allocator.allocate(&AllocationCreateDesc {
            name: "yhandi UI Storage Buffer",
            requirements,
            location: MemoryLocation::CpuToGpu,
            linear: true,
            allocation_scheme: AllocationScheme::GpuAllocatorManaged,
        })?;
        unsafe {
            device.bind_buffer_memory(ui_buffer, ui_allocation.memory(), ui_allocation.offset())?;
        }

        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(2),
        ];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(1)
            .pool_sizes(&pool_sizes);
        let descriptor_pool = unsafe { device.create_descriptor_pool(&pool_info, None)? };

        let descriptor_alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(descriptor_pool)
            .set_layouts(std::slice::from_ref(&pipeline.descriptor_set_layout));
        let descriptor_set = unsafe { device.allocate_descriptor_sets(&descriptor_alloc_info)?[0] };

        let buffer_descriptor_info = vk::DescriptorBufferInfo::default()
            .buffer(ui_buffer)
            .offset(0)
            .range(buffer_size);
        let image_descriptor_info = vk::DescriptorImageInfo::default()
            .image_view(font_image_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .sampler(font_sampler);
        let ui_image_descriptor_info = vk::DescriptorImageInfo::default()
            .image_view(ui_image_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .sampler(font_sampler);

        let write_descriptors = [
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&buffer_descriptor_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(std::slice::from_ref(&image_descriptor_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(std::slice::from_ref(&ui_image_descriptor_info)),
        ];
        unsafe {
            device.update_descriptor_sets(&write_descriptors, &[]);
        }

        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(MAX_FRAMES_IN_FLIGHT as u32);
        let command_buffers = unsafe { device.allocate_command_buffers(&alloc_info)? };

        let semaphore_info = vk::SemaphoreCreateInfo::default();
        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
        let mut image_available_semaphores = Vec::new();
        let mut render_finished_semaphores = Vec::new();
        let mut in_flight_fences = Vec::new();
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            image_available_semaphores
                .push(unsafe { device.create_semaphore(&semaphore_info, None)? });
            render_finished_semaphores
                .push(unsafe { device.create_semaphore(&semaphore_info, None)? });
            in_flight_fences.push(unsafe { device.create_fence(&fence_info, None)? });
        }

        Ok(Self {
            _entry: entry,
            instance,
            surface_loader,
            surface,
            physical_device,
            device,
            graphics_queue,
            _graphics_queue_family: graphics_queue_family,
            swapchain,
            pipeline,
            allocator: Some(allocator),
            ui_buffer,
            ui_allocation: Some(ui_allocation),
            font_image,
            font_allocation: Some(font_allocation),
            font_image_view,
            font_sampler,
            ui_image,
            ui_image_allocation: Some(ui_image_allocation),
            ui_image_view,
            sans_font,
            mono_font,
            fallback_fonts,
            font_atlas_size: atlas_width as f32,
            glyphs,
            image_atlas,
            mode,
            descriptor_pool,
            descriptor_set,
            command_pool,
            command_buffers,
            image_available_semaphores,
            render_finished_semaphores,
            in_flight_fences,
            current_frame: 0,
            metrics_cache: HashMap::new(),
            image_generations: HashMap::new(),
        })
    }

    fn sync_images(&mut self, images: &[UiImage]) -> Result<(), Box<dyn std::error::Error>> {
        let mut uploads: Vec<(u32, u32, u32, u32, &[u8])> = Vec::new();
        for image in images {
            let Some(slot) = self.image_atlas.insert(image.id, image.width, image.height) else { continue };
            let previous = self.image_generations.get(&image.id).copied();
            if !slot.fresh && previous == Some(image.generation) {
                continue;
            }
            self.image_generations.insert(image.id, image.generation);
            uploads.push((slot.x, slot.y, image.width, image.height, &image.rgba));
        }
        if uploads.is_empty() {
            return Ok(());
        }
        unsafe { self.upload_image_regions(&uploads) }
    }

    unsafe fn upload_image_regions(
        &mut self,
        regions: &[(u32, u32, u32, u32, &[u8])],
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.device.device_wait_idle()?;

        let total: u64 = regions
            .iter()
            .map(|(_, _, w, h, _)| *w as u64 * *h as u64 * 4)
            .sum();
        let buffer_info = vk::BufferCreateInfo::default()
            .size(total)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let staging_buffer = self.device.create_buffer(&buffer_info, None)?;
        let requirements = self.device.get_buffer_memory_requirements(staging_buffer);
        let mut allocation = self
            .allocator
            .as_mut()
            .unwrap()
            .allocate(&AllocationCreateDesc {
                name: "Image Upload Staging",
                requirements,
                location: MemoryLocation::CpuToGpu,
                linear: true,
                allocation_scheme: AllocationScheme::GpuAllocatorManaged,
            })?;
        self.device.bind_buffer_memory(staging_buffer, allocation.memory(), allocation.offset())?;

        let mut offsets = Vec::with_capacity(regions.len());
        {
            let mapped = allocation
                .mapped_slice_mut()
                .ok_or("image upload staging mapping failed")?;
            let mut offset = 0usize;
            for (_, _, w, h, data) in regions {
                let len = *w as usize * *h as usize * 4;
                mapped[offset..offset + len].copy_from_slice(&data[..len]);
                offsets.push(offset as u64);
                offset += len;
            }
        }

        let cmd_alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd = self.device.allocate_command_buffers(&cmd_alloc_info)?[0];
        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        self.device.begin_command_buffer(cmd, &begin_info)?;
        self.transition_image_layout(
            cmd,
            self.ui_image,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        );
        for (index, (x, y, w, h, _)) in regions.iter().enumerate() {
            let region = vk::BufferImageCopy::default()
                .buffer_offset(offsets[index])
                .buffer_row_length(0)
                .buffer_image_height(0)
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_offset(vk::Offset3D { x: *x as i32, y: *y as i32, z: 0 })
                .image_extent(vk::Extent3D { width: *w, height: *h, depth: 1 });
            self.device.cmd_copy_buffer_to_image(
                cmd,
                staging_buffer,
                self.ui_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                std::slice::from_ref(&region),
            );
        }
        self.transition_image_layout(
            cmd,
            self.ui_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        self.device.end_command_buffer(cmd)?;
        let submit_info = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        self.device.queue_submit(
            self.graphics_queue,
            std::slice::from_ref(&submit_info),
            vk::Fence::null(),
        )?;
        self.device.queue_wait_idle(self.graphics_queue)?;

        self.device
            .free_command_buffers(self.command_pool, std::slice::from_ref(&cmd));
        self.device.destroy_buffer(staging_buffer, None);
        self.allocator.as_mut().unwrap().free(allocation)?;
        Ok(())
    }

    unsafe fn transition_image_layout(
        &self,
        command_buffer: vk::CommandBuffer,
        image: vk::Image,
        old_layout: vk::ImageLayout,
        new_layout: vk::ImageLayout,
    ) {
        let (src_stage, src_access) = match old_layout {
            vk::ImageLayout::UNDEFINED => (vk::PipelineStageFlags2::TOP_OF_PIPE, vk::AccessFlags2::NONE),
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL => (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE),
            _ => (vk::PipelineStageFlags2::ALL_COMMANDS, vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE),
        };
        let (dst_stage, dst_access) = match new_layout {
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
            vk::ImageLayout::PRESENT_SRC_KHR => (vk::PipelineStageFlags2::BOTTOM_OF_PIPE, vk::AccessFlags2::NONE),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL => (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE),
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_READ),
            _ => (vk::PipelineStageFlags2::ALL_COMMANDS, vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE),
        };
        let barrier = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(src_stage)
            .src_access_mask(src_access)
            .dst_stage_mask(dst_stage)
            .dst_access_mask(dst_access)
            .old_layout(old_layout)
            .new_layout(new_layout)
            .image(image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        let dependency_info = vk::DependencyInfo::default()
            .image_memory_barriers(std::slice::from_ref(&barrier));
        self.device
            .cmd_pipeline_barrier2(command_buffer, &dependency_info);
    }

}

impl RenderBackend for VulkanBackend {
    fn new(event_loop: &winit::event_loop::EventLoop<()>) -> Result<(Self, winit::window::Window), Box<dyn std::error::Error>> {
        use glutin::config::ConfigTemplateBuilder;
        use glutin::prelude::*;
        use glutin_winit::DisplayBuilder;

        let display_builder = DisplayBuilder::new().with_window_attributes(Some(
            winit::window::WindowAttributes::default()
                .with_title("yhandi IDE")
                .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0))
                .with_transparent(false)
                .with_decorations(true)
                .with_resizable(true)
        ));

        let (window, _gl_config) = display_builder
            .build(event_loop, ConfigTemplateBuilder::new(), |configs| {
                configs.reduce(|accum, config| {
                    if config.num_samples() > accum.num_samples() { config } else { accum }
                }).unwrap()
            })
            .unwrap();

        let window = window.unwrap();
        let backend = Self::init(&window, EngineMode::NativeApp)?;
        Ok((backend, window))
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), Box<dyn std::error::Error>> {
        unsafe {
            self.device.device_wait_idle()?;
            self.swapchain.destroy(&self.device);
            self.swapchain = Swapchain::new(
                &self.instance,
                &self.device,
                self.physical_device,
                &self.surface_loader,
                self.surface,
                width,
                height,
                self.mode,
            )?;
        }
        Ok(())
    }

    fn draw_frame(&mut self, canvas: &UiCanvas) -> Result<(), Box<dyn std::error::Error>> {
        unsafe {
            self.device.wait_for_fences(
                std::slice::from_ref(&self.in_flight_fences[self.current_frame]),
                true,
                u64::MAX,
            )?;

            self.sync_images(&canvas.images)?;

            let mut primitives = Vec::with_capacity(canvas.primitives.len() + 100);
            let scale = canvas.scale_factor;

            for prim in &canvas.primitives {
                let mut p = *prim;
                p.rect.x *= scale;
                p.rect.y *= scale;
                p.rect.z *= scale;
                p.rect.w *= scale;
                p.border_radius *= scale;
                p.border_thickness *= scale;
                p.shadow_blur *= scale;
                p.shadow_offset.x *= scale;
                p.shadow_offset.y *= scale;
                if p.primitive_type == 2 {
                    match self.image_atlas.uv(p.texture_index as u32) {
                        // Map the requested sub-rectangle of the image into
                        // the full image's slot in the atlas.
                        Some(uv) => {
                            p.uv_rect = glam::Vec4::new(
                                uv.x + p.uv_rect.x * (uv.z - uv.x),
                                uv.y + p.uv_rect.y * (uv.w - uv.y),
                                uv.x + p.uv_rect.z * (uv.z - uv.x),
                                uv.y + p.uv_rect.w * (uv.w - uv.y),
                            )
                        }
                        None => continue,
                    }
                }
                primitives.push(p);
            }

            let atlas_font_size: f32 = text::ATLAS_FONT_SIZE;
            for text_cmd in &canvas.texts {
                let mut cursor_x = text_cmd.position.x;
                let font_size = text_cmd.size;

                for span in &text_cmd.spans {
                    for c in span.text.chars() {
                        let display_c = if self.glyphs.slot(c, text_cmd.font_type).is_some() { c } else { '?' };
                        let Some(slot) = self.glyphs.slot(display_c, text_cmd.font_type) else { continue };
                        let key_atlas = (display_c as u32, atlas_font_size.to_bits() as u64, text_cmd.font_type);
                        let metrics_atlas = match self.metrics_cache.get(&key_atlas) {
                            Some(metrics) => *metrics,
                            None => {
                                let metrics = self.font_for(display_c, text_cmd.font_type).metrics(display_c, atlas_font_size);
                                self.metrics_cache.insert(key_atlas, metrics);
                                metrics
                            }
                        };
                        let glyph_scale = font_size / atlas_font_size;
                        if display_c == ' ' || display_c == '\t' {
                            cursor_x += metrics_atlas.advance_width * glyph_scale * (if display_c == '\t' { 4.0 } else { 1.0 });
                            continue;
                        }

                        // Scale the 32px atlas glyph uniformly: per-glyph hinted metrics
                        // differ in aspect and made text look like a font collage.
                        let quad_w = metrics_atlas.width as f32 * glyph_scale;
                        let quad_h = metrics_atlas.height as f32 * glyph_scale;
                        // Keep subpixel positions: rounding every glyph to whole
                        // pixels independently made letter spacing uneven.
                        let mut rect_y = (text_cmd.position.y - (metrics_atlas.bounds.ymin as f32 + metrics_atlas.height as f32) * glyph_scale) * scale;
                        let mut rect_x = (cursor_x + metrics_atlas.bounds.xmin as f32 * glyph_scale) * scale;

                        let (start_x, start_y) = self.glyphs.cell_origin(slot);
                        let cell_size = text::CELL_SIZE as f32;
                        let atlas_size = self.font_atlas_size;
                        let start_y_offset = text::BASELINE_Y - (metrics_atlas.bounds.ymin as f32 + metrics_atlas.height as f32);
                        let x_offset = (cell_size - metrics_atlas.width as f32) / 2.0;
                        let glyph_tex_x = start_x + x_offset;
                        let glyph_tex_y = start_y + start_y_offset;

                        let mut u_min = glyph_tex_x / atlas_size;
                        let mut v_min = glyph_tex_y / atlas_size;
                        let mut u_max = (glyph_tex_x + metrics_atlas.width as f32) / atlas_size;
                        let mut v_max = (glyph_tex_y + metrics_atlas.height as f32) / atlas_size;

                        if text_cmd.disturbed {
                            let rand = (cursor_x * 13.0 + text_cmd.position.y * 7.0).fract();
                            u_min += rand * 0.05; v_min -= rand * 0.05; u_max += rand * 0.02; v_max -= rand * 0.02;
                            rect_x += (rand * 4.0 - 2.0) * scale; rect_y += (rand * 4.0 - 2.0) * scale;
                        }

                        primitives.push(UiPrimitive {
                            rect: glam::Vec4::new(rect_x, rect_y, quad_w * scale, quad_h * scale),
                            uv_rect: glam::Vec4::new(u_min, v_min, u_max, v_max),
                            color: span.color,
                            border_color: glam::Vec4::ZERO,
                            border_radius: 0.0,
                            border_thickness: 0.0,
                            shadow_blur: 0.0,
                            layer: text_cmd.layer,
                            shadow_offset: glam::Vec2::ZERO,
                            primitive_type: 1,
                            texture_index: 0,
                        });
                        cursor_x += metrics_atlas.advance_width * glyph_scale;
                    }
                }
            }

            crate::backend::sort_primitives_by_layer(&mut primitives);
            let primitive_count = primitives.len();
            if primitive_count > 0 {
                let mapped_slice = self
                    .ui_allocation
                    .as_mut()
                    .unwrap()
                    .mapped_slice_mut()
                    .ok_or("Failed to map GPU memory")?;
                let raw_bytes = bytemuck::cast_slice(&primitives);
                let copy_len = raw_bytes.len().min(mapped_slice.len());
                mapped_slice[..copy_len].copy_from_slice(&raw_bytes[..copy_len]);
            }

            let acquire_result = self.swapchain.loader.acquire_next_image(
                self.swapchain.swapchain,
                u64::MAX,
                self.image_available_semaphores[self.current_frame],
                vk::Fence::null(),
            );
            let image_index = match acquire_result {
                Ok((idx, _suboptimal)) => idx,
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.resize(self.swapchain.extent.width, self.swapchain.extent.height)?;
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };

            self.device.reset_fences(std::slice::from_ref(
                &self.in_flight_fences[self.current_frame],
            ))?;

            let cmd_buf = self.command_buffers[self.current_frame];
            self.device
                .reset_command_buffer(cmd_buf, vk::CommandBufferResetFlags::empty())?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device.begin_command_buffer(cmd_buf, &begin_info)?;

            let image = self.swapchain.images[image_index as usize];
            let image_view = self.swapchain.image_views[image_index as usize];
            self.transition_image_layout(
                cmd_buf,
                image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );

            let clear_alpha = if self.mode == EngineMode::Overlay { 0.0 } else { 1.0 };
            let clear_value = vk::ClearValue {
                color: vk::ClearColorValue { float32: [0.05, 0.05, 0.06, clear_alpha] },
            };
            let color_attachment = vk::RenderingAttachmentInfo::default()
                .image_view(image_view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(clear_value);
            let rendering_info = vk::RenderingInfo::default()
                .render_area(vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: self.swapchain.extent })
                .layer_count(1)
                .color_attachments(std::slice::from_ref(&color_attachment));
            self.device.cmd_begin_rendering(cmd_buf, &rendering_info);

            if primitive_count > 0 {
                self.device.cmd_bind_pipeline(cmd_buf, vk::PipelineBindPoint::GRAPHICS, self.pipeline.pipeline);
                let viewport = vk::Viewport { x: 0.0, y: 0.0, width: self.swapchain.extent.width as f32, height: self.swapchain.extent.height as f32, min_depth: 0.0, max_depth: 1.0 };
                let scissor = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: self.swapchain.extent };
                self.device.cmd_set_viewport(cmd_buf, 0, std::slice::from_ref(&viewport));
                self.device.cmd_set_scissor(cmd_buf, 0, std::slice::from_ref(&scissor));

                let screen_size = [self.swapchain.extent.width as f32, self.swapchain.extent.height as f32];
                self.device.cmd_push_constants(cmd_buf, self.pipeline.layout, vk::ShaderStageFlags::VERTEX, 0, bytemuck::cast_slice(&screen_size));
                self.device.cmd_bind_descriptor_sets(cmd_buf, vk::PipelineBindPoint::GRAPHICS, self.pipeline.layout, 0, std::slice::from_ref(&self.descriptor_set), &[]);
                self.device.cmd_draw(cmd_buf, 4, primitive_count as u32, 0, 0);
            }

            self.device.cmd_end_rendering(cmd_buf);
            self.transition_image_layout(cmd_buf, image, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR);
            self.device.end_command_buffer(cmd_buf)?;

            let wait_semaphores = [self.image_available_semaphores[self.current_frame]];
            let wait_stages = [vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT];
            let signal_semaphores = [self.render_finished_semaphores[self.current_frame]];
            let submit_info = vk::SubmitInfo::default()
                .wait_semaphores(&wait_semaphores)
                .wait_dst_stage_mask(&wait_stages)
                .command_buffers(std::slice::from_ref(&cmd_buf))
                .signal_semaphores(&signal_semaphores);
            self.device.queue_submit(self.graphics_queue, std::slice::from_ref(&submit_info), self.in_flight_fences[self.current_frame])?;

            let swapchains = [self.swapchain.swapchain];
            let image_indices = [image_index];
            let present_info = vk::PresentInfoKHR::default()
                .wait_semaphores(&signal_semaphores)
                .swapchains(&swapchains)
                .image_indices(&image_indices);
            let present_result = self.swapchain.loader.queue_present(self.graphics_queue, &present_info);
            match present_result {
                Ok(suboptimal) => {
                    if suboptimal { self.resize(self.swapchain.extent.width, self.swapchain.extent.height)?; }
                }
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.resize(self.swapchain.extent.width, self.swapchain.extent.height)?;
                }
                Err(e) => return Err(e.into()),
            }
            self.current_frame = (self.current_frame + 1) % MAX_FRAMES_IN_FLIGHT;
        }
        Ok(())
    }

    fn get_screen_size(&self) -> glam::Vec2 {
        glam::Vec2::new(self.swapchain.extent.width as f32, self.swapchain.extent.height as f32)
    }

    fn create_measurer(&self) -> TextMeasurer {
        let mut measurer = TextMeasurer::new(7.5, 9.6);
        // Every glyph in the atlas, including fallback scripts and UI icons.
        for (codepoint, font, metrics) in self.glyphs.metrics_iter() {
            if let Some(c) = char::from_u32(codepoint) {
                measurer.insert(c, font, metrics.advance);
                measurer.insert_bounds(c, font, metrics.ymin, metrics.height);
            }
        }
        measurer
    }
}

impl Drop for VulkanBackend {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            for i in 0..MAX_FRAMES_IN_FLIGHT {
                self.device.destroy_semaphore(self.image_available_semaphores[i], None);
                self.device.destroy_semaphore(self.render_finished_semaphores[i], None);
                self.device.destroy_fence(self.in_flight_fences[i], None);
            }
            self.device.destroy_descriptor_pool(self.descriptor_pool, None);
            self.device.destroy_image_view(self.ui_image_view, None);
            self.device.destroy_image(self.ui_image, None);
            if let Some(alloc) = self.ui_image_allocation.take() { let _ = self.allocator.as_mut().unwrap().free(alloc); }
            self.device.destroy_sampler(self.font_sampler, None);
            self.device.destroy_image_view(self.font_image_view, None);
            self.device.destroy_image(self.font_image, None);
            if let Some(alloc) = self.font_allocation.take() { let _ = self.allocator.as_mut().unwrap().free(alloc); }
            self.device.destroy_buffer(self.ui_buffer, None);
            if let Some(alloc) = self.ui_allocation.take() { let _ = self.allocator.as_mut().unwrap().free(alloc); }
            self.pipeline.destroy(&self.device);
            self.device.destroy_command_pool(self.command_pool, None);
            self.swapchain.destroy(&self.device);
            self.allocator = None;
            self.device.destroy_device(None);
            self.surface_loader.destroy_surface(self.surface, None);
            self.instance.destroy_instance(None);
        }
    }
}

impl VulkanBackend {

    /// Font that supplied a glyph: the primary font, or the fallback it came
    /// from. Metrics must come from the same font that was rasterized.
    fn font_for(&self, c: char, font_type: FontType) -> &fontdue::Font {
        let primary = match font_type {
            FontType::SansSerif => &self.sans_font,
            FontType::Monospace => &self.mono_font,
        };
        match self.glyphs.source(c, font_type) {
            0 => primary,
            index => self.fallback_fonts.get(index as usize - 1).unwrap_or(primary),
        }
    }
}
