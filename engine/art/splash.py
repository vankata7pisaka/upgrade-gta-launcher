"""Draws the loading screen of the engine for AMD cards (assets/splash.svg and splash-xmas.svg): our own shapes, letters as strokes (the engine has no fonts there)."""
import random,sys
out=sys.argv[1]
PALM='''<path d="M0 0 C-60 -40 -140 -30 -190 20 C-120 -10 -60 -4 0 6 Z"/><path d="M0 0 C-40 -70 -110 -100 -170 -80 C-100 -64 -50 -34 0 4 Z"/><path d="M0 0 C20 -80 80 -120 150 -110 C80 -84 36 -46 4 4 Z"/><path d="M0 0 C70 -36 150 -20 200 30 C130 4 70 2 2 6 Z"/><path d="M0 0 C40 30 70 90 60 150 C40 90 20 50 -2 8 Z"/><path d="M0 0 C-40 30 -90 70 -110 130 C-74 76 -40 40 -2 8 Z"/>'''
L={ # letter: (width, strokes) in a box 100 high, strokes 20 wide
'U':(80,'M10 0 V60 Q10 90 40 90 Q70 90 70 60 V0'),
'P':(76,'M10 100 V10 H40 Q66 10 66 36 Q66 62 40 62 H10'),
'G':(80,'M70 30 Q66 10 42 10 H40 Q10 10 10 40 V60 Q10 90 40 90 Q70 90 70 62 V54 H42'),
'R':(78,'M10 100 V10 H40 Q66 10 66 35 Q66 60 40 60 H10 M40 60 L67 100'),
'A':(84,'M9 102 L36 10 H48 L75 102 M20 70 H64'),
'D':(80,'M10 10 H34 Q70 10 70 46 V54 Q70 90 34 90 H10 Z'),
'E':(68,'M66 10 H10 V90 H66 M10 50 H58'),
'T':(76,'M0 10 H76 M38 10 V100'),
'(':(36,'M30 -6 Q10 18 10 50 Q10 82 30 106'),
'a':(66,'M56 40 V100 M56 70 Q56 48 33 48 Q10 48 10 70 Q10 92 33 92 Q56 92 56 70'),
')':(36,'M6 -6 Q26 18 26 50 Q26 82 6 106'),
' ':(34,'')}
def word(text,x,y,s,colour):
    r=[]
    for c in text:
        w,d=L[c]
        if d: r.append(f'<path d="{d}" transform="translate({x:.1f} {y:.1f}) scale({s})"/>')
        x+=(w+13)*s
    return f'<g fill="none" stroke="{colour}" stroke-width="20" stroke-linejoin="round">'+''.join(r)+'</g>',x-13*s
def width(t,s): return sum(L[c][0]+13 for c in t)*s-13*s
def picture(dark,xmas):
    W,H=1795,1506
    # As wide as the picture allows, with a margin of 110 on both sides.
    s=(W-220)/(width('UPGRADE ',1)+13+width('GT(a)',1))
    x=110; y=1215-50*s
    a,x2=word('UPGRADE ',x,y,s,'#ffffff'); b,_=word('GT(a)',x2+13*s,y,s,'url(#sun)')
    bars=''.join(f'<rect x="400" y="{yy}" width="1000" height="{h}" fill="#000"/>' for yy,h in((470,16),(548,26),(636,38),(736,52),(850,110)))
    hat='' if not xmas else '<g transform="translate(985 764) rotate(3)"><path d="M0 0 C10 -60 60 -92 120 -78 C96 -60 92 -34 98 -2 Z" fill="#e5203c"/><rect x="-12" y="-10" width="122" height="24" rx="12" fill="#fff"/><circle cx="122" cy="-74" r="16" fill="#fff"/></g>'
    dice=random.Random(7)
    snow='' if not xmas else '<g fill="#fff" opacity="0.85">'+''.join(f'<circle cx="{dice.randint(30,1765)}" cy="{dice.randint(20,1080)}" r="{4+i%4*2}"/>' for i in range(54))+'</g>'
    return f'''<?xml version="1.0" encoding="UTF-8"?>
<!-- Upgrade GT(a): the loading screen. Made by engine/art/splash.py, original shapes. -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}">
  <defs>
    <linearGradient id="sun" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff07a"/><stop offset="0.5" stop-color="#ff8a4c"/><stop offset="1" stop-color="#ff2e97"/></linearGradient>
    <mask id="bands" maskUnits="userSpaceOnUse" x="0" y="0" width="{W}" height="{H}"><rect width="{W}" height="{H}" fill="#fff"/>{bars}</mask>
  </defs>
  <circle cx="897" cy="520" r="430" fill="url(#sun)" mask="url(#bands)"/>
  {snow}
  <g fill="{dark}">
    <path d="M560 1010 C556 860 590 640 690 430 L716 438 C640 640 606 850 616 1010 Z"/><g transform="translate(703 428) scale(1.55)">{PALM}</g>
    <path d="M1290 1010 C1300 900 1286 800 1236 690 L1254 684 C1316 800 1336 900 1332 1010 Z"/><g transform="translate(1244 684) scale(1.05)">{PALM}</g>
    <rect x="380" y="936" width="1036" height="80"/>
  </g>
  <rect x="330" y="948" width="1136" height="9" rx="4" fill="#ff2e97"/>
  <g transform="translate(600 768) scale(2.1)">
    <path d="M0 58 L18 34 L92 22 L150 2 L228 6 L290 30 L330 38 L336 58 Z" fill="#ff2e97"/><path d="M110 24 L152 8 L222 10 L262 30 Z" fill="#5be7ff"/>
    <rect x="0" y="52" width="336" height="10" fill="#7a0d4a"/><circle cx="70" cy="64" r="22" fill="{dark}"/><circle cx="70" cy="64" r="10" fill="#b9a5d6"/><circle cx="270" cy="64" r="22" fill="{dark}"/><circle cx="270" cy="64" r="10" fill="#b9a5d6"/><rect x="318" y="36" width="18" height="8" fill="#fff07a"/>
  </g>
  {hat}
  {a}
  {b}
</svg>
'''
for name,dark,x in(('splash.svg','#120626',False),('splash-xmas.svg','#200a38',True)):
    open(out+'/'+name,'w',encoding='utf-8',newline='\n').write(picture(dark,x))
