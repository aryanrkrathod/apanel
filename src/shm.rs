//! Zero-copy `memfd_create` shared memory buffer backed by `wl_shm`.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::ptr;

use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::QueueHandle;

pub struct ShmBuffer {
    fd: OwnedFd,
    map: *mut u8,
    capacity: usize,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pool: WlShmPool,
    pub buffer: WlBuffer,
    pub busy: bool,
    pub fresh: bool,
}

impl ShmBuffer {
    pub fn new<D: wayland_client::Dispatch<WlShmPool, ()> + wayland_client::Dispatch<WlBuffer, ()> + 'static>(
        shm: &WlShm,
        qh: &QueueHandle<D>,
        width: i32,
        height: i32,
    ) -> io::Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        let stride = width * 4;
        let size = (stride as usize) * (height as usize);

        let name = CString::new("apanel-shm").unwrap();
        let raw_fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        if unsafe { libc::ftruncate(raw_fd, size as libc::off_t) } < 0 {
            return Err(io::Error::last_os_error());
        }

        let map = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                raw_fd,
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        let bfd: BorrowedFd<'_> = fd.as_fd();
        let pool = shm.create_pool(bfd, size as i32, qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, Format::Argb8888, qh, ());

        Ok(Self {
            fd,
            map: map as *mut u8,
            capacity: size,
            width,
            height,
            stride,
            pool,
            buffer,
            busy: false,
            fresh: true,
        })
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.map, (self.stride as usize) * (self.height as usize)) }
    }

    #[allow(dead_code)]
    pub fn ensure_size<D: wayland_client::Dispatch<WlShmPool, ()> + wayland_client::Dispatch<WlBuffer, ()> + 'static>(
        &mut self,
        qh: &QueueHandle<D>,
        width: i32,
        height: i32,
    ) -> io::Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        let stride = width * 4;
        let needed = (stride as usize) * (height as usize);
        if needed > self.capacity {
            unsafe {
                libc::munmap(self.map as *mut libc::c_void, self.capacity);
            }
            use std::os::fd::AsRawFd;
            let raw_fd = self.fd.as_raw_fd();
            if unsafe { libc::ftruncate(raw_fd, needed as libc::off_t) } < 0 {
                return Err(io::Error::last_os_error());
            }
            let map = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    needed,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    raw_fd,
                    0,
                )
            };
            if map == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            self.map = map as *mut u8;
            self.capacity = needed;
            self.pool.resize(needed as i32);
        }
        self.buffer.destroy();
        self.width = width;
        self.height = height;
        self.stride = stride;
        self.buffer = self.pool.create_buffer(0, width, height, stride, Format::Argb8888, qh, ());
        self.busy = false;
        self.fresh = true;
        Ok(())
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        unsafe {
            libc::munmap(self.map as *mut libc::c_void, self.capacity);
        }
    }
}
