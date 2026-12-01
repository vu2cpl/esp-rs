# Remove slices whose owning client is no longer connected (orphans left by
# a GUI client that removed its panafall). Non-GUI, touches nothing else.
import socket, time, select, re
t=socket.create_connection((__import__('os').environ['FLEX_IP'],4992),timeout=8); t.setblocking(False)
buf=b''; lines=[]; seq=0
def pump(s):
    global buf
    end=time.time()+s
    while time.time()<end:
        r,_,_=select.select([t],[],[],0.1)
        if r:
            buf+=t.recv(65536)
            while b'\n' in buf:
                l,buf=buf.split(b'\n',1); lines.append(l.decode('latin1').strip())
def cmd(c):
    global seq; seq+=1; t.send(f'C{seq}|{c}\n'.encode()); return seq
pump(1); cmd('sub client all'); cmd('sub slice all'); pump(2.5)
clients=set(re.findall(r'\|client (0x[0-9A-F]+) connected',' '.join(lines)))
owners={}
for l in lines:
    m=re.search(r'\|slice (\d+) .*client_handle=(0x[0-9A-F]+)',l)
    if m: owners[m.group(1)]=m.group(2)
    m=re.search(r'\|slice (\d+) in_use=0',l)
    if m: owners.pop(m.group(1),None)
print('connected clients:',clients,'slice owners:',owners)
for sl,h in sorted(owners.items()):
    if h not in clients:
        s=cmd(f'slice remove {sl}'); pump(0.8); print(f'   removed orphan slice {sl} ({h}):',[l for l in lines if l.startswith(f'R{s}|')])
s=cmd('slice list'); pump(0.8); print('slice list now:',[l for l in lines if l.startswith(f'R{s}|')])
t.close()
