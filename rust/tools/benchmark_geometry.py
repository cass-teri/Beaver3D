#!/usr/bin/env python3
"""Run each size in a fresh process; macOS time reports per-case peak RSS."""
import argparse, datetime, json, pathlib, platform, re, subprocess, sys
root=pathlib.Path(__file__).resolve().parents[1]
parser=argparse.ArgumentParser();parser.add_argument('--counts',nargs='+',type=int,default=[100_000,500_000,1_000_000,2_000_000,5_000_000]);args=parser.parse_args()
results=[]
for count in args.counts:
    command=[str(root/'target/release/beaver3d-rust'),'--benchmark',str(count)]
    if sys.platform=='darwin': command=['/usr/bin/time','-l']+command
    process=subprocess.run(command,capture_output=True,text=True)
    if process.returncode: raise SystemExit(process.stderr)
    result=json.loads(process.stdout)
    match=re.search(r'(\d+)\s+maximum resident set size',process.stderr)
    result['peakRssMiB']=int(match.group(1))/1048576 if match else None
    results.append(result);print(json.dumps(result),flush=True)
report={'timestampUtc':datetime.datetime.now(datetime.timezone.utc).isoformat(),'platform':platform.platform(),'machine':platform.machine(),'cpu':subprocess.check_output(['sysctl','-n','machdep.cpu.brand_string'],text=True).strip() if sys.platform=='darwin' else platform.processor(),'method':'Release build, fresh process per count; five orbit views at 800x600, median/worst raster times; CPU BVH preparation; one 256x256 sample, four bounces. One untextured torus/material. No USD import or GPU timing. RSS includes source geometry and prepared CPU trace scene.','results':results}
(root/'benchmarks/geometry.json').write_text(json.dumps(report,indent=2)+'\n')
