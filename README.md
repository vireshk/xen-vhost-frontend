# `xen-vhost-frontend`

## Description
This program implements Xen specific `vhost-user-frontend`. This is PoC
(proof-of-concept) implementation that lets us verify hypervisor-agnosticism of
Rust based `vhost-user` backends.

This is only tested for `AARCH64` currently.

It supports the following setups:

- Xen guests over Virtio MMIO (default).
- Xen guests over Virtio message (virtio-msg).
- Virtio message loopback, without Xen, where the virtio devices are used by
  the same Linux kernel that runs `xen-vhost-frontend`, through the kernel's
  virtio-msg userspace device bus. This is useful for testing the virtio-msg
  transport and the `vhost-user` backends without a hypervisor.

## Build and run options

The same binary supports all the setups, built with `cargo build --release`
(add `--target aarch64-unknown-linux-gnu` when cross compiling). The setup is
selected at runtime:

| Setup                     | Run                                         |
|---------------------------|---------------------------------------------|
| Xen, Virtio MMIO          | `--transport mmio`                          |
| Xen, Virtio message       | `--transport msg`                           |
| Virtio message loopback   | `--transport loopback --device <name>`      |

## Command line options

- `-s`, `--socket-path <path>` (all setups): directory of the `vhost-user`
  sockets, see below.
- `-f`, `--foreign-mapping` (Xen): use foreign memory mappings instead of
  grant mappings, see below.
- `-t`, `--transport <mmio|msg|loopback>` (all setups): virtio transport,
  `mmio` by default. `mmio` and `msg` are used with Xen guests, `loopback`
  with the virtio-msg userspace device bus, without Xen.
- `-d`, `--device <name>` (loopback): device to create, `i2c` by default. The
  name is one of the devices in `src/supported_devices.rs`.

## Key components

- [xen-vhost-frontend](https://github.com/vireshk/xen-vhost-frontend/tree/main)

  This is the Xen specific implementation of the `vhost-user-frontend` crate.
  This is based on the EPAM's
  [virtio-disk](https://github.com/xen-troops/virtio-disk) implementation.

- [Xen](https://github.com/vireshk/xen/tree/master)

  Enable following config options:

  ```
  diff --git a/xen/arch/arm/configs/arm64_defconfig b/xen/arch/arm/configs/arm64_defconfig
  index e69de29bb2d1..38ca05a8b416 100644
  --- a/xen/arch/arm/configs/arm64_defconfig
  +++ b/xen/arch/arm/configs/arm64_defconfig
  @@ -0,0 +1,3 @@
  +CONFIG_IOREQ_SERVER=y
  +CONFIG_EXPERT=y

  ```

  The "socket-path" and "foreign-mapping" arguments are described below, see
  "Command line options" above for the rest.

  "socket-path" is the path where the socket will be present. xen-vhost-frontend
  looks for a socket named in following format at this path:
  "<device-name>.sock<N>", where device-name is the name that is defined in
  "src/supported_devices.rs" and N is the index number (starts from 0) of the
  device created, as you can create multiple instances of the same device for a
  guest.

  "foreign-mapping" is of boolean type. If present, the memory regions created
  by xen-vhost-frontend will be of type xen-foreign memory, which maps the
  entire guest space in advance. With this, the guest configurations should
  contain "grant_usage=0" parameter as we need guest to send foreign memory
  regions.

  When "foreign-mapping" is not present in the arguments, the memory regions
  created by xen-vhost-frontend are of type xen-grant memory, where the memory
  is mapped/unmapped on the fly, as and when required. With this, the guest
  configuration should contain "grant_usage=1" parameter, as we need the
  guest to send grant memory regions. This parameter is only required when
  backend is running in Dom0, else this can be skipped if the backend is running
  in any of the domUs.

  xen-vhost-frontend currently supports I2C, FS, and GPIO backends. You can add
  support for more devices by adding a relevant entry in
  `src/supported_devices.rs` file. You would also need to update the following
  structure with number and size of virtqueues:
  https://github.com/vireshk/vhost/blob/main/crates/vhost-user-frontend/src/lib.rs#L185.

- [vhost-device](https://github.com/vireshk/vhost-device/tree/main)

  These are Rust based `vhost-user` backends, maintained inside the rust-vmm
  project. These are truly hypervisor-agnostic.

  Xen grant-mapping work is in progress and isn't upstreamed yet. The necessary
  changes are updated in Viresh's tree for now.

- [Linux Kernel](https://git.kernel.org/pub/scm/linux/kernel/git/vireshk/linux.git/log/?h=xen/host)

  Though the setup works fine on vanilla kernel, this branch enables the
  necessary config options to make it all work. The same image can be used for
  both host and guest kernels. User needs v6.7 or later, as it contains all
  necessary changes.

  The following kernel config options must be enabled for Xen grant and foreign
  mappings: CONFIG_XEN_GNTDEV, CONFIG_XEN_GRANT_DEV_ALLOC, CONFIG_XEN_PRIVCMD,
  CONFIG_XEN_GRANT_DMA_IOMMU, and CONFIG_XEN_VIRTIO.


## Test Setup: Xen with Virtio MMIO

The following steps lets one test I2C `vhost-device` on Xen.

- Build Xen for aarch64:

  ```
  $ ./configure --libdir=/usr/lib --build=x86_64-unknown-linux-gnu --host=aarch64-linux-gnu \
    --disable-docs --disable-golang --disable-ocamltools \
    --with-system-qemu=/root/qemu/build/i386-softmmu/qemu-system-i386
  
  $ make -j9 debball CROSS_COMPILE=aarch64-linux-gnu- XEN_TARGET_ARCH=arm64
  ```

- Run Xen via Qemu on X86 machine:

  ```
  $ qemu-system-aarch64 -machine virt,virtualization=on -cpu cortex-a57 -serial mon:stdio \
    -device virtio-net-pci,netdev=net0 -netdev user,id=net0,hostfwd=tcp::8022-:22 \
    -drive file=/home/debian-bullseye-arm64.qcow2,index=0,id=hd0,if=none,format=qcow2 \
    -device virtio-scsi-pci -device scsi-hd,drive=hd0 \
    -display none -m 8192 -smp 8 -kernel /home/xen/xen \
    -append "dom0_mem=5G,max:5G dom0_max_vcpus=7 loglvl=all guest_loglvl=all" \
    -device guest-loader,addr=0x46000000,kernel=/home/Image,bootargs="root=/dev/sda2 console=hvc0 earlyprintk=xen" \
    -device ds1338,address=0x20
  ```
  The `ds1338` entry here is required to create a virtual I2C based RTC device
  on Dom0.

  This should get Dom0 up and running.

- Build `xen-vhost-frontend` crate:

  ```
  $ git clone https://github.com/vireshk/xen-vhost-frontend
  $ cd xen-vhost-frontend
  $ cargo build --release
  $ cd ../
  ```

- Build `vhost-device` crate:

  ```
  $ git clone https://github.com/rust-vmm/vhost-device
  $ cd vhost-device
  $ cargo build --release
  $ cd ../
  ```

- Setup I2C based RTC devices on Dom0

  This is required to control the device on Dom0 from the guest.

  ```
  $ echo ds1338 0x20 > /sys/bus/i2c/devices/i2c-0/new_device
  $ echo 0-0020 > /sys/bus/i2c/devices/0-0020/driver/unbind
  ```

- Lets run everything

  First start the I2C backend. This tells the I2C backend to hook up to
  `/root/i2c.sock0` socket and wait for the master to start transacting. The
  I2C controller used here on Dom0 is named `90c0000.i2c` (can be read from
  `/sys/bus/i2c/devices/i2c-0/name`) and `32` here matches the device on I2C bus
  set in the previous commands (`0x20`).

  ```
  $ /root/vhost-device/target/release/vhost-device-i2c -s /root/i2c.sock -c 1 -l 90c0000.i2c:32'
  ```

  Then start xen-vhost-frontend, by providing path of the socket to the master
  side. This by default will create grant-mapping for the memory regions.

  ```
  $ /root/xen-vhost-frontend/target/release/xen-vhost-frontend --socket-path /root/'
  ```

  Now that all the preparations are done, lets start the guest. The guest kernel
  should have Virtio related config options enabled, along with `i2c-virtio`
  driver.

  ```
  $ xl create -c domu.conf
  ```

  The guest should boot now. Once the guest is up, you can create the I2C based
  RTC device and use it. Following will create `/dev/rtc0` in the guest, which you
  can configure with the standard `hwclock` utility.

  ```
  $ echo ds1338 0x20 > /sys/bus/i2c/devices/i2c-0/new_device
  ```

## Test Setup: Xen with Virtio message

This uses the same setup as Virtio MMIO above, with the following differences:

- The host kernel must provide the virtio-msg message interface
  (`CONFIG_VIRTIO_MSG_IO`), which `xen-vhost-frontend` uses through
  `/dev/virtio-msg-0`. `xen-vhost-frontend` waits for the device to show up.

- Start `xen-vhost-frontend` with the `msg` transport:

  ```
  $ /root/xen-vhost-frontend/target/release/xen-vhost-frontend --socket-path /root/ --transport msg
  ```

  Device events are sent as virtio-msg events through `/dev/virtio-msg-0`,
  instead of the Xen irqfd used with Virtio MMIO.

## Test Setup: Virtio message loopback

This runs everything in a single Linux instance, without Xen. The kernel's
virtio-msg userspace device bus forwards the messages of the virtio drivers to
`xen-vhost-frontend`, which passes the requests to the `vhost-user` backend.
The following steps test the I2C `vhost-device` this way, with the backend
controlling a real (emulated) I2C device of the same kernel.

- Linux kernel

  Use a kernel with virtio-msg support and enable the following config options:
  CONFIG_VIRTIO_MSG, CONFIG_VIRTIO_MSG_USERDEV, and CONFIG_I2C_VIRTIO.

  The memory used by the virtio devices is restricted to a reserved memory
  region, which `xen-vhost-frontend` maps. Add a node for it to the device
  tree, of 8 MiB at least, as `xen-vhost-frontend` maps 8 MiB of it:

  ```
  reserved-memory {
      #address-cells = <2>;
      #size-cells = <2>;
      ranges;

      dma-pool@100000000 {
          compatible = "virtio,msg-userdev", "restricted-dma-pool";
          reg = <0x1 0x00000000 0x0 0x00800000>; /* 8 MiB */
      };
  };
  ```

  The region must be within the RAM of the machine. With Qemu, dump its device
  tree with `-machine virt,dumpdtb=virt.dtb`, decompile it with `dtc`, add the
  node, compile it back and pass it with `-dtb`.

- Run Linux via Qemu, with the I2C device:

  ```
  $ qemu-system-aarch64 -machine virt -cpu cortex-a57 -serial mon:stdio \
    -device virtio-net-pci,netdev=net0 -netdev user,id=net0,hostfwd=tcp::8022-:22 \
    -drive file=/home/debian-bullseye-arm64.qcow2,index=0,id=hd0,if=none,format=qcow2 \
    -device virtio-scsi-pci -device scsi-hd,drive=hd0 \
    -display none -m 8192 -smp 8 -kernel /home/Image -dtb /home/virt.dtb \
    -append "root=/dev/sda2 console=ttyAMA0" \
    -device ds1338,address=0x20
  ```

  `/dev/virtio-msg-userdev` and `/dev/virtio-msg-0` should be present once the
  system is up.

- Build `xen-vhost-frontend` and `vhost-device` as above.

- Setup the I2C based RTC device for the backend

  ```
  $ echo ds1338 0x20 > /sys/bus/i2c/devices/i2c-0/new_device
  $ echo 0-0020 > /sys/bus/i2c/devices/0-0020/driver/unbind
  ```

- Lets run everything

  First start the I2C backend in the background, as above:

  ```
  $ /root/vhost-device/target/release/vhost-device-i2c -s /root/i2c.sock -c 1 -l 90c0000.i2c:32 &
  ```

  Then start `xen-vhost-frontend`, by providing the path of the socket. It
  adds the device to the virtio-msg bus, with the `VIRTIO_MSG_USERDEV_ADD`
  ioctl, and the virtio I2C driver probes it right away. The backend must be
  running by then.

  ```
  $ /root/xen-vhost-frontend/target/release/xen-vhost-frontend --socket-path /root/ --transport loopback --device i2c &
  ```

  A new virtio I2C adapter shows up, find its number (`N` below) in
  `/sys/bus/i2c/devices/i2c-*/name`. Create the RTC device on it, which
  creates `/dev/rtc0` that can be configured with the standard `hwclock`
  utility, with the requests going through the backend to the real device:

  ```
  $ echo ds1338 0x20 > /sys/bus/i2c/devices/i2c-N/new_device
  ```

## Sample domu.conf

  ```
  kernel="/root/Image"
  memory=512
  vcpus=3
  command="console=hvc0 earlycon=xenboot"
  name="domu"
  virtio = [ "type=virtio,device22, transport=mmio, grant_usage=1" ]
  ```

  The device type here defines the device to be emulated on the guest. The type
  value is set with the DT `compatible` string of the device. For example,
  it is `virtio,device22` for I2C and `virtio,device29` for GPIO.
