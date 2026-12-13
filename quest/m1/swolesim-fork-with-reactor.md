# [M] SwoleSim forks a guest holding reactor descriptors

## Goal

SwoleSim counts `moq-gst` `catalog` (moq-dev/moq), which, once SwoleSim answers its own command line ([kixel-ai/swole#369](https://github.com/kixel-ai/swole/pull/369)), fails setup with `unsupported fork sharing guest reactor descriptors`: `gst::init` forks while the guest holds descriptors SwoleSim's reactor models in-process (GLib's wakeup `eventfd` and the like), most likely GStreamer's registry spawning `gst-plugin-scanner`.

## Plan

Name the forking caller and the reactor descriptors it holds first (SwoleSim's panic site, or `GST_DEBUG=GST_PLUGIN_LOADING:6`). Let a guest fork with reactor descriptors open: the child keeps its copies closed to it, so the fork-then-exec a spawn makes passes (`check_exec` already needs them close-on-exec), while a use of one in the child before it execs, or one shared with the parent across the fork, fails loudly, naming it. Should the scanner's channel to its parent be one of those descriptors, model that channel across the fork in this quest too.

## Hosts

- linux - x86_64 Linux syscalls
