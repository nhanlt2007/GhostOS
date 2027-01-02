"""Launch the real JSON-RPC server over pipes, including malformed input and denied rewinds."""
import argparse, json, os, subprocess, tempfile
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--bin-dir", type=Path, default=Path("."))
ghost = (parser.parse_args().bin_dir / ("ghost.exe" if os.name == "nt" else "ghost")).resolve(strict=True)
def run(root, requests, allow=False):
    args=[ghost, "mcp"] + (["--allow-rewind"] if allow else [])
    messages = [
        {"jsonrpc":"2.0","id":"init","method":"initialize","params":{
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"ghost-check","version":"1"}}},
        {"jsonrpc":"2.0","method":"notifications/initialized"},
        {"jsonrpc":"2.0","id":0,"method":"tools/list"},
    ]
    for i,(name,arguments) in enumerate(requests,1):
        messages.append({"jsonrpc":"2.0","id":i,"method":"tools/call",
                         "params":{"name":name,"arguments":arguments}})
    data = "{\n"+"x"*1048577+"\n"+"".join(json.dumps(m)+"\n" for m in messages)
    rows = subprocess.check_output(args,cwd=root,text=True,input=data,timeout=15).splitlines()
    parsed = [json.loads(r) for r in rows]
    a,b,init,catalog,*results = parsed
    assert a["error"]["code"]==-32700 and b["error"]["code"]==-32600
    assert init["id"]=="init" and init["result"]["protocolVersion"]=="2025-11-25"
    assert {t["name"] for t in catalog["result"]["tools"]}=={
        "create_checkpoint","list_timeline","preview_diff","rewind_to_step"}
    assert [r["id"] for r in results]==list(range(1,len(requests)+1))
    return [None if r["result"]["isError"] else json.loads(r["result"]["content"][0]["text"])
            for r in results]

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    file = root/"file.rs"
    file.write_text("// before\n")
    checkpoint, = run(root,[("create_checkpoint",{})])
    step = {"step":checkpoint["step"]}
    file.write_text("// after\nAPI_KEY=hidden\n")
    rewind = ("rewind_to_step",dict(step,confirm=True))
    history, preview, denied = run(root,[("list_timeline",{}),("preview_diff",step),rewind])
    assert len(history["events"])==1 and denied is None and "after" in file.read_text()
    assert "+// after" in preview["diff"] and "-// before" in preview["diff"]
    assert "REDACTED" in preview["diff"] and "hidden" not in preview["diff"]
    rewind[1]["revision"]=preview["revision"]
    assert run(root,[rewind])==[None]
    file.write_text("// late edit")
    assert run(root,[rewind],True)==[None] and file.read_text()=="// late edit"
    file.write_text("// after\nAPI_KEY=hidden\n")
    missing, restored = run(root,[("rewind_to_step",step),rewind],True)
    assert missing is None and restored["verified"] and file.read_text()=="// before\n"
    print(f'MCP verified · checkpoint {checkpoint["elapsed_ms"]:.3f} ms · rewind {restored["elapsed_ms"]:.3f} ms')

    # Exercise structural recovery over the same stdio boundary on every host.
    folder = root / "module"
    folder.mkdir()
    nested = folder / "lib.rs"
    nested.write_bytes(b"pub fn recovered() {}\n")
    checkpoint, = run(root, [("create_checkpoint", {})])
    step = {"step": checkpoint["step"]}
    nested.unlink()
    folder.rmdir()
    preview, = run(root, [("preview_diff", step)])
    assert preview["paths"] == 1
    rewind = ("rewind_to_step", dict(step, confirm=True, revision=preview["revision"]))
    file.write_bytes(b"// manual edit\n")
    assert run(root, [rewind], True) == [None]
    assert not folder.exists() and file.read_bytes() == b"// manual edit\n"
    file.write_text("// before\n")
    restored, = run(root, [rewind], True)
    assert restored["verified"] and nested.read_bytes() == b"pub fn recovered() {}\n"
    assert file.read_text() == "// before\n"
    print(f'MCP directory recovery verified · rewind {restored["elapsed_ms"]:.3f} ms')
