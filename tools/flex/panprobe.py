# GUI client with its OWN id (never the dial's): measure pan / waterfall stream sizes. No transmit.
import socket, struct, time, select, re, sys
RADIO=__import__('os').environ['FLEX_IP']; CID='70616e70-726f-6265-2d76-753263706c02'
t=socket.create_connection((RADIO,4992),timeout=5); t.setblocking(False)
u=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); u.bind(('',0)); uport=u.getsockname()[1]; u.setblocking(False)
buf=b''; lines=[]; seq=0; pk={}; sample={}
def pump(s):
    global buf
    end=time.time()+s
    while time.time()<end:
        r,_,_=select.select([t,u],[],[],0.05)
        if t in r:
            d=t.recv(65536)
            if not d: print('TCP closed'); sys.exit()
            buf+=d
            while b'\n' in buf:
                l,buf=buf.split(b'\n',1); lines.append(l.decode('latin1').strip())
        if u in r:
            while True:
                try: d,_=u.recvfrom(8192)
                except BlockingIOError: break
                if len(d)>=28:
                    pcc=struct.unpack('>H',d[14:16])[0]
                    c=pk.setdefault(hex(pcc),[0,0]); c[0]+=1; c[1]+=len(d); sample[hex(pcc)]=d
def cmd(c):
    global seq; seq+=1; t.send(f'C{seq}|{c}\n'.encode()); return seq
def rates(tag,s=4):
    pk.clear(); pump(s)
    print(tag, {k:f'{v[0]/s:.0f} pkt/s {v[1]/s/1000:.1f} kB/s' for k,v in sorted(pk.items())})
pump(1); cmd(f'client gui {CID}'); cmd('client station PanProbe'); cmd(f'client udpport {uport}'); cmd('sub pan all'); cmd('sub slice all'); pump(3)
txt='\n'.join(lines)
pan=re.search(r'display pan (0x4[0-9A-Fa-f]+)',txt); wf=re.search(r'display waterfall (0x42[0-9A-Fa-f]+)',txt)
print('pan',pan and pan.group(1),'wf',wf and wf.group(1))
for l in lines:
    if '|display pan' in l and 'xpixels' in l: print(l[:400])
    if '|display waterfall' in l and 'line_duration' in l: print(l[:400])
if not pan: 
    s=cmd('display panafall create x=100 y=100'); pump(2)
    txt='\n'.join(lines); pan=re.search(r'display pan (0x4[0-9A-Fa-f]+)',txt); wf=re.search(r'display waterfall (0x42[0-9A-Fa-f]+)',txt); print('created',pan and pan.group(1), wf and wf.group(1))
P=pan.group(1); W=wf.group(1) if wf else None
rates('default       ')
cmd(f'display pan set {P} xpixels=240 ypixels=80 fps=8'); pump(0.5); rates('x240 y80 fps8 ')
if W:
    cmd(f'display panafall set {W} line_duration=100'); pump(0.5); rates('+ line_dur 100')
    cmd(f'display panafall set {W} line_duration=1000'); pump(0.5); rates('+ line_dur 1000')
d=sample.get('0x8003')
if d: print('pan pkt len',len(d),'hdr words',d[:28].hex(),'payload head',d[28:28+24].hex(), 'tail', d[-8:].hex())
d=sample.get('0x8004')
if d: print('wf pkt len',len(d),'payload head',d[28:28+48].hex())
for l in lines:
    if re.match(r'R\d+\|[1-9A-F]',l): print('ERR',l[:120])
    if '|display waterfall' in l and 'line_duration' in l: print(re.findall(r'line_duration=\d+',l))
t.close()
