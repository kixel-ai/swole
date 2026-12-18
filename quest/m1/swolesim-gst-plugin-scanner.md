# [XS] SwoleSim counts moq-gst catalog with no GStreamer registry

## Goal

SwoleSim counts `moq-gst` `catalog` (moq-dev/moq) when GStreamer's registry is missing or stale, as on a fresh host. SwoleSim now follows `gst::init`'s spawn of `gst-plugin-scanner` and its pipes ([kixel-ai/swole#373](https://github.com/kixel-ai/swole/pull/373), [kixel-ai/swole#410](https://github.com/kixel-ai/swole/pull/410)), but the scanner loads every host plugin, whose init code maps shared files (liborc's dual-mapped JIT, AJA's `/dev/shm` state) and opens netlink sockets, which SwoleSim keeps refusing. The bench registers `moqsink` statically and needs no scanned plugin, so moq skips the scan instead.

## Plan

Once moq-dev/moq skips the scan, run `swole sim -- -p moq-gst --bench catalog` with `GST_REGISTRY` at a fresh path and moq's swole dependency pointed at swole's `main`, then delete this quest. With `GST_REGISTRY_DISABLE=yes` every case already counts.

## Waiting

- moq-dev/moq: [moq-dev/moq#12469](https://github.com/moq-dev/moq/issues/12469) runs the catalog bench without GStreamer's plugin scan; check that the issue is closed by a merged change.

## Hosts

- linux - x86_64 Linux syscalls
