import sys
from PIL import Image, ImageDraw, ImageFont
# compose.py out.png title "label|before.png|after.png" ...
font=None
for f in ["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]:
    try: font=ImageFont.truetype(f,26)
    except Exception: pass
font=font or ImageFont.load_default()
box=(0,130,540,450)
rows=[a.split("|") for a in sys.argv[3:]]
W=540*2+60; H=60+len(rows)*(320+60)
o=Image.new("RGB",(W,H),(255,255,255)); d=ImageDraw.Draw(o)
d.text((20,15),"Before (main 21ffa20)",fill=(0,0,0),font=font); d.text((560,15),"After",fill=(0,0,0),font=font)
y=60
for label,b,a in rows:
    d.text((20,y+5),label,fill=(80,80,80),font=font); y+=40
    o.paste(Image.open(b).crop(box),(0,y)); o.paste(Image.open(a).crop(box),(560,y)); y+=320+20
o.save(sys.argv[1])
