import socket, time, sys
u=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); u.bind(('',9999)); u.settimeout(1.0)
end=time.time()+float(sys.argv[1]); n=0; first=last=None; gaps=[]
while time.time()<end:
    try: d,_=u.recvfrom(2048)
    except socket.timeout:
        if n: print(f'burst: {n}/376 packets over {last-first:.2f} s, biggest gap {max(gaps or [0])*1000:.0f} ms', flush=True)
        n=0; first=last=None; gaps=[]; continue
    t=time.time()
    if first is None: first=t
    else: gaps.append(t-last)
    last=t; n+=1
