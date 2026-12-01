# Prototype of the dial as a stand-alone GUI client. No xmit, no transmit set.
import socket, struct, time, select, re, sys, wave
RADIO=__import__('os').environ['FLEX_IP']
CID='6b6e6f62-6469-616c-2d76-753263706c01'   # fixed id: the radio keeps this client's slice/profile
t=socket.create_connection((RADIO,4992),timeout=5); t.setblocking(False)
u=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); u.bind(('',0)); uport=u.getsockname()[1]; u.setblocking(False)
buf=b''; lines=[]; seq=0; pk={}; audio=[]; want=None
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
                    sid=struct.unpack('>I',d[4:8])[0]; pcc=struct.unpack('>H',d[14:16])[0]
                    c=pk.setdefault((hex(sid),hex(pcc)),[0,0,len(d)]); c[0]+=1; c[1]+=len(d)
                    if pcc==0x03e3 and sid==want: audio.append(d[28:])
def cmd(c):
    global seq; seq+=1; t.send(f'C{seq}|{c}\n'.encode()); return seq
def reply(s):
    for l in lines:
        if l.startswith(f'R{s}|'): return l
def brief(keys,maxn=30):
    global lines
    n=0
    for l in lines:
        if any(k in l for k in keys) and n<maxn:
            n+=1
            if '|slice ' in l: print('  ',' '.join(re.findall(r'(slice \d+|in_use=\S+|RF_frequency=\S+| mode=\S+|dax=\S+|tx=\S+|active=\S+|audio_level=\S+|audio_mute=\S+|pan=\S+)',l))[:250])
            elif '|interlock' in l: print('   interlock',' '.join(re.findall(r'(state=\S+|source=\S+|reason=\S+|tx_allowed=\S+)',l)))
            else: print('  ',l[:230])
    lines=[]
pump(1); brief(['V1','H'],3)
a=cmd(f'client gui {CID}'); b=cmd('client program KnobDial'); c=cmd('client station KnobDial')
pump(1.5); print('--- gui:',reply(a),'| program:',reply(b),'| station:',reply(c))
cmd('sub slice all'); cmd('sub tx all'); cmd('sub client all'); cmd('sub pan all'); cmd('sub audio_stream all')
s=cmd(f'client udpport {uport}')
pump(2.0); print('--- after registering'); brief(['|client ','|slice ','display pan','display waterfall','interlock','R%d|'%s],20)
s=cmd('slice list'); pump(0.5); print('--- slice list:',reply(s)); sl=reply(s)
if sl and sl.split('|')[2].strip()=='' :
    s=cmd('display panafall create x=100 y=100'); pump(1.5); print('--- panafall create:',reply(s)); brief(['|slice ','display pan'],8)
s=cmd('stream create type=remote_audio_rx compression=none'); pump(1.0); r=reply(s); print('--- remote_audio_rx:',r); brief(['audio_stream','|stream '],4)
if r and r.split('|')[1]=='0': want=int(r.split('|')[2],16)
pk.clear(); pump(4.0)
print('--- UDP in 4 s:')
for k,v in sorted(pk.items()): print('   stream',k[0],'pcc',k[1],v[0],'pkts',v[1]//4,'B/s, pkt',v[2],'B')
brief(['interlock','|transmit freq'],4)
if audio:
    raw=b''.join(audio); n=len(raw)//4; f=struct.unpack('>%df'%n,raw[:n*4])
    pkmax=max(abs(x) for x in f); print('--- audio: %d floats, %.1f s stereo 24k, peak %.3f'%(n,n/2/24000,pkmax))
    w=wave.open('/Volumes/HUB_NVME/claude-scratch/esp-rs/flex/rx.wav','wb'); w.setnchannels(2); w.setsampwidth(2); w.setframerate(24000)
    w.writeframes(struct.pack('<%dh'%n,*[max(-32768,min(32767,int(x*32767))) for x in f])); w.close()
t.close(); print('--- disconnected')
