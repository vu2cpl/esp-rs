import socket, time, select, re
t=socket.create_connection((__import__('os').environ['FLEX_IP'],4992),timeout=5); t.setblocking(False)
buf=b''; lines=[]
def pump(s):
    global buf
    end=time.time()+s
    while time.time()<end:
        r,_,_=select.select([t],[],[],0.1)
        if r:
            buf+=t.recv(65536)
            while b'\n' in buf:
                l,buf=buf.split(b'\n',1); lines.append(l.decode('latin1').strip())
pump(1)
for i,c in enumerate(['sub client all','sub slice all','sub tx all','slice list'],1):
    t.send(f'C{i}|{c}\n'.encode())
pump(2)
for l in lines:
    if '|radio slices' in l: print('  ',re.findall(r'slices=\d+ panadapters=\d+',l))
    elif '|client ' in l or 'R4|' in l: print('  ',l[:200])
    elif '|slice ' in l: print('  ',' '.join(re.findall(r'(slice \d+|in_use=\S+|RF_frequency=\S+|dax=\S+|tx=\S+|active=\S+|client_handle=\S+)',l)))
    elif '|transmit freq' in l: print('  ',' '.join(re.findall(r'(freq=\S+|rfpower=\S+|tx_slice_mode=\S+|dax=\S+|mic_selection=\S+|inhibit=\S+)',l)))
    elif '|interlock' in l and 'state=' in l: print('  ',' '.join(re.findall(r'(state=\S+|source=\S+|reason=\S+|tx_allowed=\S+)',l)))
t.close()
