import os,time,sys
fd=os.open('/dev/cu.usbmodem13301',os.O_RDONLY|os.O_NONBLOCK)
t=time.time()
out=open(sys.argv[1],'w')
while time.time()-t<float(sys.argv[2]):
    try:
        b=os.read(fd,4096); out.write(b.decode('utf-8','replace')); out.flush()
    except BlockingIOError: time.sleep(0.05)
    except OSError: break
