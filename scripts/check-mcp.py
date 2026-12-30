"""Launch the real JSON-RPC server over pipes, including malformed input and denied rewinds."""
import json, subprocess, tempfile
from pathlib import Path

ghost = Path("ghost").resolve()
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
