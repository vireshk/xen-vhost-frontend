// Copyright 2022-2023 Linaro Ltd. All Rights Reserved.
//          Viresh Kumar <viresh.kumar@linaro.org>
//
// SPDX-License-Identifier: Apache-2.0

use clap::Parser;
use seccompiler::SeccompAction;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use lazy_static::lazy_static;
use vhost_user_frontend::{Generic, VhostUserConfig, VirtioDevice, VirtioDeviceType};
use vmm_sys_util::eventfd::{EventFd, EFD_NONBLOCK};
use xen_bindings::bindings::ioreq;

use super::{
    guest::XenGuest, interrupt::XenInterrupt, mmio::XenMmio, supported_devices::SUPPORTED_DEVICES,
    vmsg::XenVmsg, Error, Result, XsHandle, BACKEND_PATH,
};

pub const VIRTIO_MMIO_IO_SIZE: u64 = 0x200;

/// Virtio transport used with the guest.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq)]
enum Transport {
    /// Virtio MMIO
    Mmio,
    /// Virtio message
    Msg,
    /// Virtio message loopback, a device on the host without Xen
    Loopback,
}

#[derive(Parser, Debug)]
#[clap(author, version, about, long_about = None)]
struct DeviceArgs {
    /// Location of vhost-user Unix domain socket.
    #[clap(short, long)]
    socket_path: String,
    /// Memory mapping, foreign or grant.
    #[clap(short, long)]
    foreign_mapping: bool,
    /// Virtio transport.
    #[clap(short, long, value_enum, default_value_t = Transport::Mmio)]
    transport: Transport,
    /// Device name for loopback test.
    #[clap(short = 'd', long, default_value = "i2c")]
    device: String,
}

struct DeviceInfo {
    name: &'static str,
    compatible: String,
    index: u32,
}

impl DeviceInfo {
    fn new(name: &'static str, id: u32) -> Self {
        DeviceInfo {
            name,
            compatible: format!("virtio,device{}", id),
            index: 0,
        }
    }

    fn index(&mut self) -> String {
        self.index += 1;
        (self.index - 1).to_string()
    }
}

lazy_static! {
    static ref DEVICES: Mutex<HashMap<String, DeviceInfo>> = {
        let mut map = HashMap::new();

        for entry in SUPPORTED_DEVICES.iter() {
            let dev = DeviceInfo::new(entry.0, entry.1);
            map.insert(dev.compatible.clone(), dev);
        }
        Mutex::new(map)
    };
    static ref DEVICE_ARGS: DeviceArgs = DeviceArgs::parse();
}

pub fn is_loopback() -> bool {
    DEVICE_ARGS.transport == Transport::Loopback
}

pub struct XenDevice {
    pub gdev: Mutex<Generic>,
    pub mmio: Option<Mutex<XenMmio>>,
    pub vmsg: Option<Mutex<XenVmsg>>,
    // Keeps the xenstore connection of the device open.
    pub _xsh: Option<XsHandle>,
    pub dev_id: u32,
    pub addr: u64,
    pub irq: u8,
    // None for loopback
    pub guest: Option<Arc<XenGuest>>,
    interrupt: Mutex<Option<Arc<XenInterrupt>>>,
}

impl XenDevice {
    pub fn new(dev_id: u32, guest: Option<Arc<XenGuest>>) -> Result<Arc<Self>> {
        let (xsh, compatible, addr, irq) = if let Some(guest) = &guest {
            let mut xsh = XsHandle::new()?;
            let be = xsh.connect_dom(dev_id, guest.fe_domid)?;

            let dev_dir = format!("{}/{}/{}", BACKEND_PATH, guest.fe_domid, dev_id);
            let compatible = xsh.read_str(&dev_dir, "type")?;
            let addr = xsh.read_int(&be, "base")? as u64;
            let irq = xsh.read_int(&be, "irq")? as u8;

            (Some(xsh), compatible, addr, irq)
        } else {
            let val = SUPPORTED_DEVICES
                .iter()
                .find(|(name, _)| *name == DEVICE_ARGS.device)
                .ok_or(Error::XenDevNotSupported(DEVICE_ARGS.device.clone()))?
                .1;

            (None, format!("virtio,device{}", val), 0, 0)
        };

        let mut devices = DEVICES.lock().unwrap();
        let dev = devices
            .get_mut(&compatible)
            .ok_or(Error::XenDevNotSupported(compatible))?;

        let device_type = VirtioDeviceType::from(dev.name);
        let (num, size) = device_type.queue_num_and_size();

        let vu_cfg = VhostUserConfig {
            socket: DEVICE_ARGS.socket_path.to_owned() + dev.name + ".sock" + &dev.index(),
            num_queues: num,
            queue_size: size as u16,
        };

        println!(
            "Connecting to {} device backend over {} socket..",
            dev.name, vu_cfg.socket
        );

        let gdev = Generic::new(
            vu_cfg,
            SeccompAction::Allow,
            EventFd::new(EFD_NONBLOCK).unwrap(),
            device_type,
        )
        .map_err(Error::VhostFrontendError)?;

        let msg = DEVICE_ARGS.transport != Transport::Mmio;

        let (mmio, vmsg) = if msg {
            let vmsg = XenVmsg::new(&gdev, guest.clone(), addr, DEVICE_ARGS.foreign_mapping)?;
            (None, Some(Mutex::new(vmsg)))
        } else {
            let mmio = XenMmio::new(
                &gdev,
                guest.clone().unwrap(),
                addr,
                DEVICE_ARGS.foreign_mapping,
            )?;
            (Some(Mutex::new(mmio)), None)
        };

        let dev = Arc::new(Self {
            gdev: Mutex::new(gdev),
            mmio,
            vmsg,
            _xsh: xsh,
            dev_id,
            addr,
            irq,
            guest,
            interrupt: Mutex::new(None),
        });

        if msg {
            // Wait for the host to create the misc device.
            let mut logged = false;

            loop {
                let vmsg = dev.vmsg.as_ref().unwrap();
                let ret = vmsg.lock().unwrap().setup_vmsg_events(dev.clone());

                match ret {
                    Ok(()) => break,
                    Err(e) if !logged => {
                        println!("Waiting for the virtio-msg device: {:?}", e);
                        logged = true;
                    }
                    Err(_) => (),
                }

                thread::sleep(Duration::from_millis(100));
            }
        }

        // Virtio MMIO interrupts the guest with an irqfd, virtio-msg with an event.
        *dev.interrupt.lock().unwrap() = Some(XenInterrupt::new(dev.clone(), !msg));

        // Loopback: add the device now that its messages and events are handled.
        if dev.guest.is_none() {
            XenVmsg::add_device(0)?;
        }

        Ok(dev)
    }

    pub fn interrupt(&self) -> Arc<XenInterrupt> {
        // We use interrupt.take() here to drop the reference to Arc<XenInterrupt>, as the same
        // isn't required anymore.
        self.interrupt.lock().unwrap().as_ref().unwrap().clone()
    }

    pub fn guest(&self) -> &Arc<XenGuest> {
        self.guest.as_ref().unwrap()
    }

    pub fn setup_ioreq(&self) -> Result<()> {
        self.guest()
            .xdm
            .lock()
            .unwrap()
            .map_io_range_to_ioreq_server(self.addr, VIRTIO_MMIO_IO_SIZE)
    }

    pub fn destroy_ioreq(&self) -> Result<()> {
        self.guest()
            .xdm
            .lock()
            .unwrap()
            .ummap_io_range_from_ioreq_server(self.addr, VIRTIO_MMIO_IO_SIZE)
    }

    pub fn io_event(&self, ioreq: &mut ioreq) -> Result<()> {
        match &self.mmio {
            Some(mmio) => mmio.lock().unwrap().io_event(ioreq, self),
            None => self
                .vmsg
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .io_event(ioreq, self),
        }
    }

    pub fn exit(&self) {
        if let Some(interrupt) = self.interrupt.lock().unwrap().take() {
            interrupt.exit();
        }

        self.gdev.lock().unwrap().reset();
        self.gdev.lock().unwrap().shutdown();

        self.destroy_ioreq().ok();
    }
}
