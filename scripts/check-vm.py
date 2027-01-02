"""Run inside the disposable Linux ARM64 QEMU lab described in RESULTS.md."""
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import tempfile
import time

# Only the virtual disk survives a cut. The expected list is on a separate
# path in the guest, synced before the fault and checked after remount.
INIT = r"""#!/bin/busybox sh
set -eu
export PATH=/bin:/usr/bin:/sbin
/bin/busybox --install -s /bin
mount -t devtmpfs devtmpfs /dev
mount -t proc proc /proc
mount -t sysfs sysfs /sys
for m in virtio_mmio virtio_blk crc32c_generic crc16 mbcache jbd2 ext4; do
    insmod /$m.ko
done
mount -t ext4 /dev/vda /disk
mkdir -p /disk/repo
cd /disk/repo
read params < /proc/cmdline
set -- ${params##* -- }
op=$1
point=$2
count=$3
if [ "$op" = cut ]; then
    mkdir src
    i=0
    while [ "$i" -lt "$count" ]; do
        echo "item $i" > "src/$i"
        i=$((i+1))
    done
    if [ "$4" = packed ]; then
        ghost checkpoint --pack-base
    else
        ghost checkpoint
    fi
    echo revised > src/0
    sha256sum src/* > /disk/expected
    if [ "$point" != published ]; then
        ghost checkpoint
        echo modified > src/0
        rm src/1
        echo extra > src/new
    fi
    sync
    export GHOST_TEST_ROOT="$PWD" GHOST_TEST_READY=/tmp/ready
    export GHOST_TEST_PAUSE="$point" GHOST_TEST_STEP=2
    child --exact recovery::tests::child --nocapture &
    pid=$!
    while [ ! -s /tmp/ready ]; do kill -0 "$pid"; sleep 0.01; done
    test "$(cat /tmp/ready)" = "$point"
    echo "CUT-READY $point"
    wait "$pid"
    exit 1
fi
status=$(ghost status)
echo "$status"
if [ "$4" = packed ]; then
    test -f .ghostos/snapshots/1/data.pack
else
    test -d .ghostos/snapshots/1/data
fi
test -f .ghostos/snapshots/2/parent
grep -q delta-v1 .ghostos/snapshots/2/manifest.json
case "$point" in
    published)
        echo "$status" | grep -q 'events=1 .*pending=checkpoint'
        echo damaged > src/1
        ghost rewind 2 ;;
    committed)
        echo "$status" | grep -q 'events=3 .*pending=rewind'
        sha256sum -c /disk/expected >/dev/null
        echo later > src/0
        ghost checkpoint
        test "$(cat src/0)" = later
        ghost rewind 2 ;;
    *)
        echo "$status" | grep -q 'events=2 .*pending=rewind'
        if ghost checkpoint || ghost rewind 1; then exit 1; fi
        ghost rewind 2 ;;
esac
sha256sum -c /disk/expected >/dev/null
test "$(find src -type f | wc -l)" -eq "$count"
test ! -e src/new
status=$(ghost status)
echo "$status"
events=3
if [ "$point" = committed ]; then events=5; fi
echo "$status" | grep -q "events=$events .*pending=none"
sync
cd /
umount /disk
echo "RECOVERED $point"
poweroff -f
"""

def build():
    # Alpine ARM64 EFI zboot header contains the gzipped image offset.
    kernel = Path("/boot/vmlinuz-virt").read_bytes()
    if kernel[4:8] != b"zimg" or kernel[24:28] != b"gzip":
        raise RuntimeError("expected ARM64 gzip zboot kernel")
    offset = struct.unpack_from("<I", kernel, 8)[0]
    import zlib
    Path("Image").write_bytes(zlib.decompress(kernel[offset:], 31))
    root = Path("initrd")
    root.mkdir()
    (root/"init").write_text(INIT)
    (root/"init").chmod(0o755)
    subprocess.run(["sh","-ec", """
        mkdir bin dev proc sys tmp disk sbin
        cp /bin/busybox.static bin/busybox
        cp /lab/child /lab/ghost bin/
        for m in virtio_mmio virtio_blk crc32c_generic crc16 mbcache jbd2 ext4; do
            gzip -dc "$(find /lib/modules -name "$m.ko.gz")" > "$m.ko"
        done
        find . | cpio -o -H newc > ../initramfs
    """], cwd=root, check=True)

def boot(op, point, count, storage):
    start = time.monotonic_ns()
    args = ["qemu-system-aarch64","-machine","virt,accel=tcg","-cpu","max",
            "-smp","2","-m","384","-nographic","-nodefaults","-no-reboot",
            "-serial","stdio","-nic","none","-kernel","Image","-initrd","initramfs",
            "-drive","if=none,id=d,file=disk.raw,format=raw,cache=writeback",
            "-device","virtio-blk-device,drive=d",
            "-append",f"console=ttyAMA0 quiet panic=1 rdinit=/init -- {op} {point} {count} {storage}"]
    marker = ("CUT-READY " if op == "cut" else "RECOVERED ") + point
    with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          stdin=subprocess.DEVNULL, text=True) as vm:
        signal.alarm(240)
        try:
            for line in vm.stdout:
                print(line.rstrip(), flush=True)
                if line.strip() == marker:
                    if op == "cut":
                        vm.kill()
                        if vm.wait(timeout=10) != -signal.SIGKILL:
                            raise RuntimeError("VM was not killed")
                    elif vm.wait(timeout=15):
                        raise RuntimeError("recovery VM exited abnormally")
                    print(f"{op} {point} {count} files {(time.monotonic_ns()-start)/1e6:.3f} ms")
                    return
            raise RuntimeError(f"missing {marker}")
        finally:
            signal.alarm(0)
            if vm.poll() is None:
                vm.kill()

def timeout(*_):
    raise TimeoutError("guest deadline exceeded")

if __name__ == "__main__":
    signal.signal(signal.SIGALRM, timeout)
    count = int(sys.argv[1]) if len(sys.argv)>1 else 10000
    storage = sys.argv[2] if len(sys.argv)>2 else "tree"
    if storage not in ("packed", "tree"):
        raise ValueError("use packed or tree")
    if not 128 <= count <= 10000:
        raise ValueError("use 128 to 10000 files")
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        build()
        for point in ("published", "first-move", "before-sync", "committed"):
            subprocess.run(["mkfs.ext4","-F","-q","disk.raw","192M"],check=True)
            boot("cut",point,count,storage)
            boot("recover",point,count,storage)
            Path("disk.raw").unlink()
