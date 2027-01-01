# Local feasibility experiment, 2027-01-01

Run only on the trusted self image, Apple Silicon with Xcode and the pinned
moq and rind commits available in local git repositories under ~/work.
There is no guest isolation, general Mach-O parser, exception recovery or
untrusted binary support. The addresses, stack, cache and trace sizes are
experimental, for just these inputs. See the companion report on main.

From this tag's root in a fresh checkout

```sh
(cd spikes/apple && bash prepare.sh)
nix develop --command quest gate bash spikes/apple/paths.sh
nix develop --command quest gate bash -c 'cd spikes/apple && bash verify.sh'
nix develop --command quest gate bash -c 'cd spikes/apple && cc placement.c -o target/placement && target/placement && env -u SDKROOT -u DEVELOPER_DIR /usr/bin/python3 lines.py'
```

The first script archives dependencies and generates Darwin assembly from
the existing trampoline. The second builds the two source-path variants.
The third runs the original, checks disassembly, runs two expected-fault
subprocesses and records the measurements in the format of results.txt.
The last command probes fixed placement without overwrite and counts distinct
64-byte lines from the dynamic guest PCs (case, instructions, lines), in
original/short/long order. Its observations are in extra.txt. The third and
fourth commands overwrite scratch files in target. Rebuilds can change layout.
The interposer's second line in each pair is cumulative after a direct zone call.
