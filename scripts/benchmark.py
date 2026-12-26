"""Measure a Windows Ethernet lab. No bridge or firewall changes."""
import argparse
import ctypes as ct
import ipaddress
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import time

WARMUP = 15
DURATION = 120
MIN_SAMPLES = 1000


def percentile(values, p):
    if not values:
        raise ValueError("No successful RTT measurements")
    return sorted(values)[math.ceil(len(values) * p / 100) - 1]


def ping(target, period, seconds):
    """Measure elapsed time instead of the integer-millisecond ICMP reply field."""
    ip = ipaddress.IPv4Address(target)
    api = ct.WinDLL("iphlpapi.dll", use_last_error=True)
    api.IcmpCreateFile.restype = ct.c_void_p
    api.IcmpCloseHandle.argtypes = [ct.c_void_p]
    api.IcmpSendEcho.argtypes = [
        ct.c_void_p, ct.c_uint32, ct.c_void_p, ct.c_uint16,
        ct.c_void_p, ct.c_void_p, ct.c_uint32, ct.c_uint32
    ]
    address = int.from_bytes(ip.packed, "little")
    data = ct.create_string_buffer(32)
    reply = ct.create_string_buffer(1024)
    h = api.IcmpCreateFile()
    if not h or h == ct.c_void_p(-1).value:
        raise ct.WinError(ct.get_last_error())
    samples = []
    lost = 0
    try:
        until = time.perf_counter() + seconds
        while time.perf_counter() < until:
            before = time.perf_counter()
            count = api.IcmpSendEcho(h, address, data, 32, None, reply, len(reply), 500)
            elapsed = time.perf_counter() - before
            if count and reply.raw[:4] == ip.packed and reply.raw[4:8] == bytes(4):
                samples.append(elapsed * 1000)
            else:
                lost += 1
            time.sleep(max(0, period - elapsed))
    finally:
        api.IcmpCloseHandle(h)
    return samples, lost


def wait_for(timestamp):
    if timestamp is None:
        return
    delay = timestamp - time.time()
    if delay < -1:
        raise ValueError("Scheduled start is in the past")
    time.sleep(max(0, delay))


def save(file, result):
    with file.open("x", encoding="utf-8") as f:
        json.dump(result, f, indent=2)
    print(file)


def measure(args):
    target = ipaddress.IPv4Address(args.server)
    if not target.is_private or target.is_loopback or target.is_unspecified:
        raise ValueError("Use a private IPv4 lab server address")
    cmd = ["iperf3", "-c", str(target), "-p", str(args.port), "-J",
           "-O", str(WARMUP), "-t", str(DURATION), "-b", args.rate]
    if args.direction == "download":
        cmd.append("-R")
    wait_for(args.start_at)
    started = time.time()
    with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
        try:
            time.sleep(WARMUP + 1)
            if process.poll() is not None:
                raise RuntimeError("iperf3 stopped during warmup: " + str(process.communicate()))
            # Stay within the measured traffic interval.
            samples, lost = ping(target, 0.075, DURATION - 2)
            out, error = process.communicate(timeout=30)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
    report = json.loads(out)
    if process.returncode or "error" in report:
        raise ValueError(report.get("error", error.decode(errors="replace")))
    received = report["end"]["sum_received"]
    save(args.output, {
        "type": "client", "client": args.client, "path": args.path, "run": args.run,
        "direction": args.direction, "server": str(target), "port": args.port,
        "start": started, "rate": args.rate, "duration": received["seconds"],
        "mbps": received["bits_per_second"] / 1e6, "rtt_ms": samples,
        "lost": lost, "retransmits": report["end"]["sum_sent"].get("retransmits")
    })


def cpu_ticks():
    ticks = [ct.c_uint64() for _ in range(3)]
    if not ct.windll.kernel32.GetSystemTimes(*map(ct.byref, ticks)):
        raise OSError("GetSystemTimes failed")
    idle, kernel, user = (value.value for value in ticks)
    return kernel + user, idle


def cpu(args):
    wait_for(args.start_at)
    started = time.time()
    time.sleep(WARMUP)
    old_total, old_idle = cpu_ticks()
    load = []
    for _ in range(DURATION):
        time.sleep(1)
        total, idle = cpu_ticks()
        load.append(100 * (1 - (idle - old_idle) / (total - old_total)))
        old_total, old_idle = total, idle
    save(args.output, {"type": "cpu", "start": started, "run": args.run,
                       "direction": args.direction, "load": load})


def compare(records, clients):
    groups = {}
    if not clients or len(set(clients)) != len(clients):
        raise ValueError("Expected distinct client IDs")
    for row in records:
        key = (row["run"], row["direction"], row.get("path"), row.get("client"))
        if key in groups:
            raise ValueError(f"Duplicate measurement {key}")
        groups[key] = row
    passed = True
    for run in (1, 2, 3):
        for direction in ("upload", "download"):
            group = (run, direction)
            monitor = groups[group + (None, None)]
            load = monitor["load"]
            mean = sum(load) / len(load)
            if len(load) < DURATION or not 80 <= mean <= 90:
                raise ValueError(f"{group} requires 80–90% mean CPU, observed {mean:.2f}%")
            for path in ("reference", "winswitch"):
                rows = [groups[group + (path, client)] for client in clients]
                starts = [r["start"] for r in rows]
                if path == "winswitch":
                    starts.append(monitor["start"])
                if max(starts) - min(starts) > 2:
                    raise ValueError(f"{group} {path}: align starts within two seconds")
                if len({(r["server"], r["port"]) for r in rows}) != len(rows):
                    raise ValueError("Use a separate iperf3 port for each client")
            for client in clients:
                ref, sw = (groups[group + (path, client)] for path in ("reference", "winswitch"))
                if any(ref[k] != sw[k] for k in ("rate", "port", "server")):
                    raise ValueError("Different client paths, ports or offered loads")
                for row in (ref, sw):
                    if (len(row["rtt_ms"]) < MIN_SAMPLES or row["duration"] < DURATION - 1
                            or not all(math.isfinite(x) and x >= 0 for x in row["rtt_ms"])):
                        raise ValueError(f"Insufficient valid samples for {group} {client}")
                if ref["mbps"] < 250:
                    raise ValueError(f"Reference throughput too low for {group} {client}")
                delta = percentile(sw["rtt_ms"], 95) - percentile(ref["rtt_ms"], 95)
                ok = delta < 1 and sw["mbps"] >= 250
                passed &= ok
                print(run, direction, client, "PASS" if ok else "FAIL",
                      f'{sw["mbps"]:.2f} Mbps, p95 delta {delta:+.4f} ms, '
                      f'p50 {percentile(sw["rtt_ms"], 50):.3f}, p99 {percentile(sw["rtt_ms"], 99):.3f}, '
                      f'lost ref/switch {ref["lost"]}/{sw["lost"]}, CPU {mean:.1f}%')
    return passed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("measure", "cpu"):
        p = commands.add_parser(name)
        p.add_argument("--run", type=int, required=True, choices=(1, 2, 3))
        p.add_argument("--direction", required=True, choices=("upload", "download"))
        p.add_argument("--output", type=Path, required=True)
        p.add_argument("--start-at", type=float, help="Common UTC Unix timestamp")
        if name == "measure":
            p.add_argument("--client", required=True)
            p.add_argument("--path", choices=("reference", "winswitch"), required=True)
            p.add_argument("--server", required=True)
            p.add_argument("--rate", default="260M")
            p.add_argument("--port", type=int, default=5201)
    p = commands.add_parser("compare")
    p.add_argument("folder", type=Path)
    p.add_argument("--clients", nargs="+", required=True)
    args = parser.parse_args()
    if args.command == "compare":
        rows = [json.loads(p.read_text(encoding="utf-8")) for p in args.folder.glob("*.json")]
        return 0 if compare(rows, args.clients) else 1
    if os.name != "nt":
        raise ValueError("Measure on Windows, or use compare with existing reports")
    if args.output.exists():
        raise FileExistsError(args.output)
    (cpu if args.command == "cpu" else measure)(args)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, KeyError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f"Measurement incomplete: {error}")
