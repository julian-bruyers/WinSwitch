# Ethernet hardware validation

Protect existing connectivity. Use a local session, a test router and test
interfaces. Disable any alternate path on the **test clients** for the test
so that packets cannot bypass the switch. Never form a physical loop.
The tests in this repository do not automatically modify a real bridge.

## Current evidence

- A Windows 11 AMD64 PC with a Realtek 2.5 GbE uplink and an ASIX USB
  Ethernet port negotiated 1 Gbit/s on each link. A wired client had
  Internet access while the host had only a link-local IPv4 address.
  Software IPv4 and UDPv4 checksums on the virtual adapter restored a
  DHCP lease and a default route. HTTPS over IPv4 and IPv6 and a game
  server TCP connection were tested using the bridge source addresses.
  Stopping the background session restored the physical lease and custom
  DNS settings. Starting the same profile again reproduced the initial
  link-local address and then obtained a DHCP lease automatically.
  In that run IPv4 was ready after about 35 seconds. The IPv6 default
  route arrived about six minutes after startup. Both protocols passed
  source-bound HTTPS checks. The wired port carried unicast traffic in
  both directions with no reported packet errors.
  No simultaneous throughput measurement was made.
- On other equipment, check the uplink lease, gateway and manual DNS
  before startup. Check `WinSwitch doctor --dhcp --json` after startup,
  test the client independently and recheck the original settings after
  `WinSwitch stop`. Repeat with the same profile. A successful request
  over Wi-Fi or a VPN cannot verify the bridge.
- The software tests cover simulated bridge operations and failure cases,
  terminal rendering, CLI, local named pipes and the benchmark evaluator.
  They do not certify packet forwarding.
- Additional hardware checks remain open, including all speed and
  latency measurements. Record exact Windows build, driver and adapter
  details, wired link rates, USB hub paths and test server capacity.

## Functional checks

1. Save a local baseline of IP, DNS, routes, bindings and existing bridges.
   Run the elevated `WinSwitch doctor` and review actual port eligibility.
2. Connect one uplink and one client on separate adapters. Test Temporary.
   Verify the PC and client can reach the router, obtain leases, resolve
   DNS and reach another local machine. Check ARP and IPv6 neighbor
   discovery where available. Confirm that the upstream machine sees
   the client's original Ethernet address.
3. Stop and compare adapter settings to the baseline. DHCP lease values
   may change. Check that the bridge has disappeared and unrelated
   interfaces and virtual switches are unchanged.
4. Repeat with at least two clients. Test bidirectional exchange between
   clients and each client's access to the uplink. Confirm both source MACs
   upstream. Check unplugging and reconnecting a USB adapter and sleep/wake.
   Repeat with the uplink, multiple simultaneous adapter losses and the TUI
   closed in This Session and Autostart. Confirm that a returning port rejoins
   while another is still absent. A replacement with a different GUID must
   remain unbridged. Stop the session and verify no automatic reactivation.
   On a stable network close the TUI and trace the controller for two minutes.
   Confirm it does not start netsh or PowerShell at fixed intervals.
   Verify that resume triggers a check. Test stopping while
   the service is waiting for a missing USB NIC and during a burst of events.
5. Exercise closing the temporary owner, reconnecting from a second TUI,
   `WinSwitch stop`, and interrupted startup. Reboot with This Session
   active and confirm the bridge, temporary service and its staged executable
   are gone. Verify that recovery
   blocks deletion on ownership conflicts.
6. On a test machine install Autostart. Move the portable copy elsewhere.
   Reboot and check connectivity from a client before sign-in. Test delayed
   USB detection, service stop, resume and `WinSwitch uninstall` using the matching portable
   version. Recheck the machine after service removal.
7. Test a clean Windows 11 machine without Rust or development tools.
   Record the EXE hash and the result of each case.

## Performance checks

Use a fast local iperf3 server on the router side with ICMP echo allowed.
Use one iperf3 server process per client, on different TCP ports. Use
Windows clients with Python 3.11+ and iperf3 on PATH. An example server
address below is 192.168.10.10. Use your own lab address. Synchronize
clocks first. Keep background traffic, adapters and link speeds comparable.

For each run, choose a UTC Unix timestamp several seconds in the future
and share that same number with all participants. Start one instance per
client. Use distinct filenames in an existing empty results directory.
Repeat for three runs, both directions, and both reference hardware switch
and WinSwitch. Use the same client name, rate, server and port in each pair.

```powershell
# Server, separate terminals
iperf3 -s -p 5201
iperf3 -s -p 5202

# Generate ONE timestamp per simultaneous group
$when = [DateTimeOffset]::UtcNow.AddMinutes(2).ToUnixTimeSeconds()
# Transfer this value to the clients and the Windows switch PC
python scripts/benchmark.py measure --path winswitch --client A --server 192.168.10.10 --port 5201 --direction upload --run 1 --start-at $when --output A-ws-up-1.json
python scripts/benchmark.py measure --path winswitch --client B --server 192.168.10.10 --port 5202 --direction upload --run 1 --start-at $when --output B-ws-up-1.json

# On the switch PC during the WinSwitch run
python scripts/benchmark.py cpu --run 1 --direction upload --start-at $when --output cpu-up-1.json

# After collecting all JSON reports into one folder
python scripts/benchmark.py compare results --clients A B
```

The CPU command observes the whole PC. Supply a separate repeatable workload
to keep mean CPU usage at 80–90% during the switch runs. The harness does
not create CPU stress. It offers 260 Mbit/s per client after a 15-second
warmup and measures 120 seconds of TCP throughput. It collects at least
1,000 successful short ICMP probes per run using a high-resolution client
timer. These timings include client scheduling and processing overhead.
The comparator rejects incomplete runs and unsynchronized client groups.
Report any losses, spikes, CPU variability and TCP retransmissions separately.

Required per client and direction for each loaded run:

- At least 250 Mbit/s received payload.
- p95 RTT via WinSwitch minus p95 RTT via the reference switch below 1 ms.
  Exactly 1 ms fails.

Repeat the simultaneous test with three to five PCIe clients plus USB
clients as available. Check cable capacity first. Five clients need at
least 1.25 Gbit/s of useful uplink bandwidth. A single client never proves
multi-client performance. Separately observe idle, 95–100% CPU, uncapped
saturation (`--rate 0`), and the difference between open and closed TUI.
Do not mix those reports into the acceptance directory.
