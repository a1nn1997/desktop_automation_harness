#!/usr/bin/env python3
import base64, json, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from PIL import Image

BIN = str(Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / 'target/release/harness').resolve())
requests = []
target = {'path': 'valid.png'}

class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = json.dumps({'object':'list','data':[{'id':'vision-test'}]}).encode()
        self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(req)
        msgs = req.get('messages') or []
        has_tool = any(m.get('role')=='tool' for m in msgs)
        if not has_tool:
            call = {'id':'call_img','type':'function','function':{'name':'read_image','arguments':json.dumps({'file_path':target['path']})}}
            chunks = [
                {'choices':[{'delta':{'role':'assistant','tool_calls':[dict(call, index=0)]},'finish_reason':None}]},
                {'choices':[{'delta':{},'finish_reason':'tool_calls'}],'usage':{'prompt_tokens':10,'completion_tokens':4,'total_tokens':14}},
            ]
        else:
            chunks = [
                {'choices':[{'delta':{'role':'assistant','content':'done'},'finish_reason':None}]},
                {'choices':[{'delta':{},'finish_reason':'stop'}],'usage':{'prompt_tokens':10,'completion_tokens':4,'total_tokens':14}},
            ]
        data = ''.join('data: '+json.dumps(c)+'\n\n' for c in chunks)+'data: [DONE]\n\n'
        try:
            self.send_response(200); self.send_header('Content-Type','text/event-stream'); self.send_header('Content-Length',str(len(data))); self.end_headers(); self.wfile.write(data.encode())
        except OSError: pass

server = ThreadingHTTPServer(('127.0.0.1',0), Fixture)
threading.Thread(target=server.serve_forever, daemon=True).start()
port = server.server_port

tmp = tempfile.TemporaryDirectory(); base = Path(tmp.name); ws=base/'ws'; ws.mkdir(); cfg=base/'cfg.json'
img = Image.new('RGB',(16,16),(0,17,0))
valid = ws/'valid.png'; img.save(valid, format='PNG', optimize=True)
raw = valid.read_bytes()
trunc = ws/'truncated.png'; trunc.write_bytes(raw[:33])
print('valid png bytes:', len(raw), 'signature:', raw[:8].hex())
assert len(raw) == 81, len(raw)
assert Image.open(valid).size == (16,16)
cfg.write_text(json.dumps({'data_dir':str(base/'data'),'freefall':{'enabled':False},'harness':{'base_url':f'http://127.0.0.1:{port}/v1','model':'vision-test','api_key':'fixture-key','auto_discover_local':False,'request_timeout_secs':10,'context_window_tokens':131072,'context_output_reserve_tokens':128,'compaction_backend':'native'}}))

def run_case(label, path):
    target['path'] = path
    requests.clear()
    p = subprocess.run([BIN,'--config',str(cfg),'-p',f'inspect {path}','--format','json'], cwd=ws, capture_output=True, text=True, timeout=60)
    recs = list(requests)
    blob = json.dumps(recs, ensure_ascii=False)
    b64 = base64.b64encode((ws/path).read_bytes()).decode()
    parts = [part for req in recs for m in req.get('messages',[]) if isinstance(m.get('content'),list) for part in m['content'] if part.get('type')=='image_url']
    print(f'{label}: exit={p.returncode} requests={len(recs)} image_parts={len(parts)} base64_forwarded={b64 in blob} result={(p.stdout or p.stderr).strip()[:180]!r}')

run_case('valid_16x16_png', 'valid.png')
run_case('truncated_33b_png', 'truncated.png')
server.shutdown()
