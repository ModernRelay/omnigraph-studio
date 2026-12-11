import sys
from PIL import Image
# crop.py out.png in1.png [in2.png ...] — the left dock of each, stacked side by side with a gap
ims=[Image.open(p).crop((0,130,540,440)) for p in sys.argv[2:]]
w=sum(i.width for i in ims)+20*(len(ims)-1); h=max(i.height for i in ims)
o=Image.new("RGB",(w,h),(128,128,128)); x=0
for i in ims: o.paste(i,(x,0)); x+=i.width+20
o.save(sys.argv[1])
