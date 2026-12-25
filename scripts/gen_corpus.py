from pathlib import Path
import re

ROOT = Path(__file__).resolve().parent.parent
FX = ROOT / 'fixtures'
MANIFEST = FX / 'manifest.toml'

STYLE_FMT = "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"
EVENT_FMT = "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"

def style_line(name="Default", font="Liberation Sans", size=48,
               pc="&H00FFFFFF", sc="&H000000FF", oc="&H00000000", bc="&H80000000",
               bold=0, italic=0, underline=0, strike=0, sx=100, sy=100,
               sp=0, angle=0, borderstyle=1, outline=2, shadow=1, align=2,
               ml=40, mr=40, mv=40, enc=1):
    return (f"Style: {name},{font},{size},{pc},{sc},{oc},{bc},{bold},{italic},"
            f"{underline},{strike},{sx},{sy},{sp},{angle},{borderstyle},"
            f"{outline},{shadow},{align},{ml},{mr},{mv},{enc}")

def build_script(title, styles, events, extra_info="", legacy_v4=False, fonts_section=""):
    s = ["[Script Info]",
         f"Title: {title}",
         "ScriptType: v4.00" if legacy_v4 else "ScriptType: v4.00+",
         "PlayResX: 1280",
         "PlayResY: 720",
         "ScaledBorderAndShadow: yes"]
    if extra_info:
        s.append(extra_info.rstrip())
    s += ["", "[V4 Styles]" if legacy_v4 else "[V4+ Styles]", STYLE_FMT]
    s += styles
    s += ["", "[Events]", EVENT_FMT]
    s += [f"Dialogue: {ev}" for ev in events]
    if fonts_section:
        s += ["", fonts_section.rstrip()]
    return "\n".join(s) + "\n"

fixtures = []

def add(name, title, category, styles, events, width=1280, height=720,
        timestamps=(1000,), extra_info="", legacy_v4=False, fonts_section=""):
    for ev in events:
        if not re.match(r"^\d+,\d+:\d\d:\d\d\.\d\d,\d+:\d\d:\d\d\.\d\d,", ev):
            raise ValueError(f"malformed event in {name}: {ev!r}")
    text = build_script(title, styles, events, extra_info, legacy_v4, fonts_section)
    fixtures.append(dict(name=name, category=category, width=width, height=height,
                         timestamps=list(timestamps), codepage=None, text=text))

base = [style_line()]

# 25-33: alignment + margins
for n, al in enumerate(range(1, 10), start=25):
    names = {1:"bottom_left",2:"bottom_center",3:"bottom_right",
             4:"mid_left",5:"mid_center",6:"mid_right",
             7:"top_left",8:"top_center",9:"top_right"}
    add(f"{n}_align_{al}_{names[al]}", f"Alignment {al} with margins", "dialogue",
        [style_line(size=44, align=al, ml=70, mr=70, mv=55)],
        [f"0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Alignment {al} margin test line"])

# 34 colors
add("34_colors_override", "Override colours 1c-4c and \\c", "typesetting",
    [style_line(size=44, outline=4, shadow=3, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,180)\\c&H00FFFF&}Yellow primary",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,180)\\1c&HFF8800&}Orange one",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,360)\\3c&H4040FF&\\bord5}Blue outline",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,360)\\4c&H00FF00&\\shad4}Green shadow",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,540)\\c&HFFFFFF&\\alpha&H80&}Half visible",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,540)\\c&H0000FF&}Red primary"])

# 35 alpha channels
add("35_alpha_channels", "Alpha channels 1a-4a", "typesetting",
    [style_line(size=44, outline=5, shadow=3, align=5, oc="&H0000A0FF", bc="&H00000080")],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,170)\\1a&H60&}Primary alpha",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,170)\\2a&H40&\\kf100}Secondary alpha",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,350)\\3a&HC0&}Outline alpha",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,350)\\4a&H30&}Shadow alpha",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,540)\\alpha&H90&\\outline=0}Override alpha"])

# 36 anisotropic borders/shadows
add("36_borders_aniso", "Anisotropic borders and shadows", "typesetting",
    [style_line(size=46, outline=2, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,180)\\xbord7\\ybord2}Wide border",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,180)\\xbord2\\ybord6}Tall border",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,370)\\xshad9\\yshad2}Right shadow",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,370)\\xshad-4\\yshad8}Up-left shadow",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,550)\\bord4\\shad6}Bord shadow"])

# 37 scaled border no
add("37_scaled_border_no", "ScaledBorderAndShadow no", "dialogue",
    [style_line(size=44, outline=6, shadow=4, align=2, ml=80, mr=80, mv=70)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Unscaled border and shadow text"],
    extra_info="ScaledBorderAndShadow: no")

# 38 scale and spacing
add("38_scale_spacing", "fscx fscy and fsp spacing", "typesetting",
    [style_line(size=40, outline=2, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,180)\\fscx150\\fscy110}Wide text",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,180)\\fscx75\\fscy140}Narrow tall",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,370)\\fsp6}Spaced letters",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,370)\\fsp-1.5}Tight letters",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,550)\\fs58\\fscx120}Big scaled"])

# 39 angle rotations
add("39_angle_rotate", "Style angle and frz rotations", "typesetting",
    [style_line(size=44, outline=2, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,180)\\frz12}Rotate +12",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,180)\\frz-18}Rotate -18",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,370)\\fr-32}Legacy fr -32",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,370)\\frz38}Rotate +38",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,550)\\fax0.25}Shear x 0.25"])

# 40 underline strike
add("40_underline_strike", "Underline strike bold italic combinations", "dialogue",
    [style_line(size=46, outline=2, shadow=0, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,180)\\b1}Bold {\\b0}normal {\\b900}heavy",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,320)\\i1}Italic {\\i0}upright {\\u1}underlined",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,460)\\s1}struck {\\s0}{\\u1\\s1}both",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,580)\\u1\\s1\\b1\\i1}all attributes"])

# 41 reset named styles
add("41_reset_named", "Reset named style and default reset", "dialogue",
    [style_line("Default", size=44, pc="&H00FFFFFF", outline=2, shadow=1),
     style_line("Alt", "DejaVu Sans", 40, pc="&H0080FF80", oc="&H004020A0", outline=4, shadow=2, italic=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,180)\\b1\\i1\\c&H0000FF&}Bold yellow{\\rAlt} Alt style{\\r} back default",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,340)\\fs60\\frz8}Scaled rotated {\\rAlt}reset alt",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,520)\\fnDejaVu Sans\\fs36\\c&HFFC080&}Font override"])

# 42 multiline breaks
add("42_multiline_breaks", "Hard and soft line breaks", "dialogue",
    [style_line(size=44, outline=2, shadow=1, align=5, ml=100, mr=100, mv=60)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,220)}First line\\NSecond line\\NThird line",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,440)}Soft\\nbreak\\njoin",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an8\\pos(640,600)}Top aligned\\Nmulti-line text",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,A\\hB\\hC\\hD hard spaces"])

# 43 wrap style 1
add("43_wrap_style1", "WrapStyle 1 greedy wrap", "dialogue",
    [style_line(size=42, outline=2, shadow=1, align=2, ml=300, mr=300, mv=60)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,This is a long dialogue line for greedy end of line wrapping mode one test",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an8}A second long line near the top margin that wraps greedily according to style one"],
    extra_info="WrapStyle: 1")

# 44 wrap style 3
add("44_wrap_style3", "WrapStyle 3 smart bottom", "dialogue",
    [style_line(size=42, outline=2, shadow=1, align=2, ml=320, mr=320, mv=60)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Balance these words across wrapped lines using smart bottom heavy wrapping mode three",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an8}Another balanced line for top alignment with WrapStyle three and long words"],
    extra_info="WrapStyle: 3")

# 45 CJK wrapping
add("45_wrap_cjk", "CJK wrapping with IPAGothic", "dialogue",
    [style_line("Default", "IPAGothic", 42, outline=2, shadow=1, align=2, ml=280, mr=280, mv=60)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,日本語の字幕は長い行を適切に折り返す必要があります。これはテストです。",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an8}漢字とひらがなとカタカナの混在した文章で改行位置を確認します。"],
    extra_info="WrapStyle: 0")

# 46 bidi mixed
add("46_bidi_mixed", "Mixed LTR RTL BiDi punctuation", "dialogue",
    [style_line("Default", "DejaVu Sans", 44, outline=2, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Hello مرحبا world 123",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,300)}Text (مرحبا) [بالعالم] end",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,480)}مرحبا 2024 test بالعالم"])

# 47 drawing boxes
add("47_drawing_boxes", "Drawing boxes borders shadows", "typesetting",
    [style_line("Default", "Liberation Sans", 48, pc="&H0040C0FF", oc="&H00202020", bc="&H80000000", outline=4, shadow=3, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(320,240)\\p1}m 0 0 l 200 0 200 140 0 140{\\p0}",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(800,240)\\c&H00FF80&\\3c&HFF0000&\\p1}m 0 40 l 100 0 200 40 100 80{\\p0}",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,520)\\bord0\\shad0\\c&HFF8040&\\p1}m -160 0 l 160 0 160 120 -160 120{\\p0}"])

# 48 drawing p2 p3
add("48_drawing_p2_p3", "Drawing p2 and p3 scales", "typesetting",
    [style_line("Default", "Liberation Sans", 48, pc="&H0000FFFF", oc="&H00000000", outline=2, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an7\\pos(100,100)\\p2}m 0 0 l 500 0 500 220 0 220{\\p0}",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an7\\pos(760,100)\\c&H80FF80&\\p3}m 0 0 l 1200 0 1200 500 0 500{\\p0}",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an7\\pos(300,420)\\c&HFFA0A0&\\p1}m 0 0 l 260 0 260 180 0 180{\\p0}"])

# 49 move animation
add("49_move_anim", "Move animation across frame", "typesetting",
    [style_line(size=50, outline=3, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\move(250,200,1030,200,0,4000)}Moving across",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\move(640,520,640,300,500,3500)\\c&H00A0FF&}Moving up"],
    timestamps=[800, 2000, 3200])

# 50 fade complex
add("50_fade_complex", "Fade and fade complex", "typesetting",
    [style_line(size=50, outline=3, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,220)\\fad(600,600)}Simple fade text",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,420)\\fade(255,0,128,200,900,1600,3000)}Complex fade"],
    timestamps=[500, 1500, 3000])

# 51 tween colour
add("51_tween_color", "Tween colors", "typesetting",
    [style_line(size=52, outline=3, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,240)\\c&H0000FF&\\t(0,2500,\\c&H00FF00&)}Color tween",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,440)\\3c&HFFFFFF&\\bord3\\t(500,2000,2.0,\\3c&HFF0000&\\1a&H80&)}Outline tween"],
    timestamps=[500, 1500, 3200])

# 52 tween scale/rotate
add("52_tween_scale_rot", "Tween scale and rotation", "typesetting",
    [style_line(size=48, outline=3, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,240)\\t(200,2500,0.5,\\fscx180\\fscy180\\frz15)}Growing rotated",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,460)\\fax0.1\\fay0.1\\t(0,2000,\\fax-0.2\\fay-0.1)}Shear tween"],
    timestamps=[600, 1800, 3200])

# 53 tween border/blur
add("53_tween_border_blur", "Tween border shadow blur", "typesetting",
    [style_line(size=50, outline=2, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,240)\\t(0,2500,\\bord8\\shad5)}Border shadow grow",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,450)\\blur1\\t(300,2200,\\blur5\\be2)}Blur tween"],
    timestamps=[800, 2200])

# 54 clip vector inverse
add("54_clip_vector_inverse", "Vector clip and inverse clip", "typesetting",
    [style_line(size=58, outline=3, shadow=0, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,200)\\clip(m 380 130 l 900 170 840 280 420 250 c)}Vector shape clip",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,390)\\iclip(500,330,780,450)}Inverse rect clip",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,580)\\iclip(m 260 520 l 1020 520 1020 650 260 650 c)}Inverse vector clip"])

# 55 karaoke variants
add("55_karaoke_variants", "Karaoke k kf ko kt variants", "typesetting",
    [style_line(size=50, pc="&H0000FFFF", sc="&H00FFFFFF", outline=3, shadow=1, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,200)}{\\k60}Hard {\\k80}steps {\\kf100}sweep",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,380)}{\\ko80}Outline {\\ko80}reveal {\\ko80}test",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,540)}{\\kt150\\k70}Offset {\\k80}start {\\K100}cap sweep"],
    timestamps=[900, 1700, 2600])

# 56 collisions stack
add("56_collisions_stack", "Collision stacking normal timestamps", "typesetting",
    [style_line(size=46, outline=2, shadow=1, align=2, ml=60, mr=60, mv=50)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Bottom line A",
     "0,0:00:00.50,0:00:05.00,Default,,0,0,0,,Bottom line B stacked",
     "0,0:00:01.20,0:00:05.00,Default,,0,0,0,,Bottom line C stacked higher",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an8}Top line A",
     "0,0:00:00.60,0:00:05.00,Default,,0,0,0,,{\\an8}Top line B stacked"],
    timestamps=[300, 1200, 2600])

# 57 layers overlap
add("57_layers_overlap", "Layer ordering with overlapping events", "typesetting",
    [style_line("Default", "Liberation Sans", 64, pc="&H00FFFFFF", oc="&H00000000", outline=3, shadow=2, align=5),
     style_line("Alt", "Liberation Sans", 52, pc="&H0000FFFF", oc="&H00402020", outline=2, shadow=1, align=5)],
    ["2,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,360)}TOP LAYER",
     "1,0:00:00.00,0:00:05.00,Alt,,0,0,0,,{\\pos(610,390)\\frz-8}mid layer shadow",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(680,330)\\c&H4080FF&\\p1}m -180 -60 l 180 -60 180 60 -180 60{\\p0}"])

# 58 layoutres scaling
add("58_layoutres_scale", "LayoutRes scaling", "dialogue",
    [style_line(size=40, align=2, ml=40, mr=40, mv=40)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,LayoutRes scaling test text",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an8\\pos(640,120)}Positioned at 640 120"],
    extra_info="LayoutResX: 640\nLayoutResY: 360")

# 59 borderstyle3 multiline
add("59_borderstyle3_multiline", "BorderStyle 3 multi-line box", "typesetting",
    [style_line("Box", "Liberation Sans", 44, pc="&H000000FF", oc="&H002020C0", bc="&H60000000", borderstyle=3, outline=6, shadow=2, align=5, ml=80, mr=80)],
    ["0,0:00:00.00,0:00:05.00,Box,,0,0,0,,{\\pos(640,260)}Boxed line one\\NBoxed line two",
     "0,0:00:00.00,0:00:05.00,Box,,0,0,0,,{\\pos(640,520)\\3c&H00FF80&\\bord4}Green boxed text"])

# 60 blur mix
add("60_blur_mix", "Blur and be edge mix", "typesetting",
    [style_line(size=50, outline=3, shadow=0, align=5)],
    ["0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,220)\\be1}Blur edges one",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(900,220)\\blur0.8}Blur 0.8",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,460)\\blur2.5}Blur 2.5",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(340,600)\\be3}Be three"])



def E(text, style="Default", layer=0, ml=0, mr=0, mv=0, start="0:00:00.00", end="0:00:05.00"):
    return f"{layer},{start},{end},{style},,{ml},{mr},{mv},,{text}"

# 61 fallback Greek/Cyrillic
add("61_fallback_greek_cyrillic", "Greek and Cyrillic fallback", "dialogue",
    [style_line(size=42, align=2, ml=80, mr=80, mv=60)],
    [E("Greek letters: Καλημέρα κόσμε Ωμέγα αβγδε ζηθικλμνξο"),
     E("Cyrillic letters: Привет мир Москва Яблоко Ёлка"),
     E("Mixed: café — Привет — Ελληνικά — naïve")],
    timestamps=[1000])

# 62 fallback CJK mixed
add("62_fallback_cjk_mixed", "CJK fallback with Latin", "dialogue",
    [style_line(size=42, align=2, ml=60, mr=60, mv=50)],
    [E("Latin and 日本語のテキスト fallback test"),
     E("漢字とひらがなとカタカナ：こんにちは世界"),
     E("Mixed glyphs: AあBいCうDえEおFかGき")],
    timestamps=[1000])

# 63 font alias and unknown fallback
add("63_font_alias_fallback", "Font aliases and unknown fallback", "dialogue",
    [style_line("Default", "Arial", 44, align=5),
     style_line("Alt", "Missing Font Name XYZ", 40, align=5)],
    [E(r"{\pos(640,170)}Arial family name"),
     E(r"{\pos(640,330)\fnArial}Inline Arial family"),
     E(r"{\pos(640,490)\fnMissing Font XYZ}Unknown family fallback"),
     E("Dialogue with Alt style")],
    timestamps=[1000])

# 64 font size and scale overrides
add("64_fs_scale_reset", "Font size decimals and scales", "typesetting",
    [style_line(size=40, align=5, outline=2, shadow=1)],
    [E(r"{\pos(640,170)\fs24.5}Decimal size {\fs0}reset size {\fs-5}negative reset"),
     E(r"{\pos(640,340)\fs72\fscx60\fscy80}Big narrow tall"),
     E(r"{\pos(640,520)\fscx150\fscy75}Wide short {\fscx100\fscy100}normal")],
    timestamps=[1000])

# 65 tween acceleration
add("65_anim_t_accel", "Tween acceleration timing", "typesetting",
    [style_line(size=48, align=5, outline=3, shadow=1)],
    [E(r"{\pos(640,220)\c&H0000FF&\t(0,3000,0.5,\c&H00FF00&\fscx140\fscy140)}Accel grow color"),
     E(r"{\pos(640,460)\t(200,2800,2.0,\frz25\bord6\3c&HFF00FF&)}Accel rotate border")],
    timestamps=[700, 1600, 2800])

# 66 move fade complex
add("66_anim_move_fade_complex", "Move and complex fade timing", "typesetting",
    [style_line(size=50, align=5)],
    [E(r"{\move(260,180,1020,180,200,3800)\fad(400,400)}Moving faded line"),
     E(r"{\pos(640,430)\fade(255,20,180,200,800,2200,3600)}Complex fade timed")],
    timestamps=[300, 1000, 2200, 3400])

# 67 color alpha tween
add("67_color_alpha_tween", "Colour and alpha channel tweens", "typesetting",
    [style_line(size=50, outline=4, shadow=2, align=5)],
    [E(r"{\pos(360,220)\c&HFF0000&\t(0,2000,\c&H00FF00&\1a&H80&)}Primary colour alpha tween"),
     E(r"{\pos(900,220)\3c&HFFFFFF&\bord6\t(500,2500,\3c&H0000FF&\3a&HC0&)}Outline tween"),
     E(r"{\pos(640,460)\alpha&H00&\t(0,3000,\alpha&HA0&\4a&H40&)}All alpha tween")],
    timestamps=[600, 1500, 2900])

# 68 nonuniform shear
add("68_nonuniform_shear", "Nonuniform shear and scaling", "typesetting",
    [style_line(size=46, outline=2, shadow=1, align=5)],
    [E(r"{\pos(340,190)\fax0.35}Shear X positive"),
     E(r"{\pos(900,190)\fax-0.3}Shear X negative"),
     E(r"{\pos(340,360)\fay0.3}Fay vertical shear"),
     E(r"{\pos(900,360)\fay-0.25\fscx120\fscy80}Scaled fay"),
     E(r"{\pos(640,550)\fax0.2\fay0.15\frz-12}Combined shear rotate")],
    timestamps=[1000])

# 69 rotate3d org
add("69_rotate3d_org", "3D rotations with org pivot", "typesetting",
    [style_line(size=46, outline=2, shadow=1, align=5)],
    [E(r"{\pos(360,200)\org(360,420)\frx25}Rotate X around org"),
     E(r"{\pos(900,200)\org(900,420)\fry-30}Rotate Y around org"),
     E(r"{\pos(640,520)\org(640,360)\frx-20\fry20}Both axes org")],
    timestamps=[1000])

# 70 rotate3d combo
add("70_rotate3d_combo", "Combined 3D transforms and shear", "typesetting",
    [style_line(size=44, outline=2, shadow=1, align=5)],
    [E(r"{\pos(340,200)\frx15\fry20\frz-18}3D combo"),
     E(r"{\pos(900,200)\frx-25\frz25\fax0.15}frx frz shear"),
     E(r"{\pos(640,500)\fry35\fay0.1\fscx130}frY shear scale")],
    timestamps=[1000])

# 71 legacy \a alignment values
add("71_legacy_a_values", "Legacy SSA alignment tag values", "typesetting",
    [style_line(size=34, align=5, outline=2, shadow=0)],
    [E(r"{\pos(320,190)\a1}legacy a1"),
     E(r"{\pos(640,190)\a2}legacy a2"),
     E(r"{\pos(960,190)\a3}legacy a3"),
     E(r"{\pos(320,340)\a4}legacy a4"),
     E(r"{\pos(640,340)\a5}legacy a5"),
     E(r"{\pos(960,340)\a6}legacy a6"),
     E(r"{\pos(320,490)\a7}legacy a7"),
     E(r"{\pos(640,490)\a8}legacy a8"),
     E(r"{\pos(960,490)\a9}legacy a9"),
     E(r"{\pos(320,620)\a10}legacy a10"),
     E(r"{\pos(960,620)\a11}legacy a11")],
    timestamps=[1000])

# 72 pos/an ordering
add("72_pos_an_order", "Position and alignment ordering", "typesetting",
    [style_line(size=42, align=2, outline=2, shadow=1)],
    [E(r"{\an7\pos(120,120)}an7 then pos"),
     E(r"{\pos(640,360)\an5}pos then an5"),
     E(r"{\an1\pos(140,600)\an9}second an ignored"),
     E(r"{\an9\pos(1140,140)}bottom right origin"),
     E(r"{\an8\pos(640,660)}second an ignored too")],
    timestamps=[1000])

# 73 wrap style override q
add("73_wrap_override_q", "Per-event wrap style override", "typesetting",
    [style_line(size=36, align=2, outline=2, shadow=1, ml=300, mr=300, mv=50)],
    [E(r"{\q1}This is a long event line for greedy wrap override q one with enough words to wrap"),
     E(r"{\an8\q3}Balance these words across wrapped lines using smart bottom wrap override q three"),
     E(r"{\an7\q2}No wrap\Nhard break only"),
     E(r"{\an1\q0}This is a long event line for normal wrap override q zero with several words")],
    timestamps=[1000],
    extra_info="WrapStyle: 0")

# 74 hard spaces and trimming
add("74_hardspace_trim", "Hard spaces and leading trailing trim", "typesetting",
    [style_line(size=44, align=5, outline=2, shadow=1)],
    [E(r"{\pos(640,180)\an5}trailing spaces   "),
     E(r"{\pos(640,300)\an5}trailing hard space\h"),
     E(r"{\pos(640,420)\an5}A\hB   C"),
     E(r"{\pos(640,540)\an5}   leading spaces")],
    timestamps=[1000])

# 75 drawing pbo baseline offsets
add("75_drawing_pbo", "Drawing baseline offset pbo", "typesetting",
    [style_line(size=48, align=5, outline=2, shadow=1)],
    [E(r"{\an7\pos(180,160)\p1\pbo0}m 0 0 l 300 0 300 150 0 150{\p0}"),
     E(r"{\an7\pos(640,160)\p1\pbo-40}m 0 0 l 300 0 300 150 0 150{\p0}"),
     E(r"{\an7\pos(180,400)\p1\pbo35}m 0 0 l 300 0 300 150 0 150{\p0}"),
     E(r"{\an5\pos(900,500)\p1\pbo-25}m -90 -55 l 90 -55 90 55 -90 55{\p0}")],
    timestamps=[1000])

# 76 drawing splines
add("76_drawing_splines", "Drawing bezier and b splines", "typesetting",
    [style_line("Draw", "Liberation Sans", 48, pc="&H0040A0FF", oc="&H00000000", bc="&H80000000",
                outline=3, shadow=2, align=5)],
    [E(r"{\an7\pos(120,120)\p1}m 20 120 b 80 0 180 0 240 120 l 260 220 b 200 300 80 300 20 220 c{\p0}", style="Draw"),
     E(r"{\an7\pos(700,120)\c&H00FF80&\p1}m 40 200 s 60 20 180 20 220 200 p 260 220 260 80 c{\p0}", style="Draw"),
     E(r"{\an7\pos(200,420)\c&HFF8040&\p1}m 0 0 l 200 0 b 240 60 280 120 240 180 l 0 180 c{\p0}", style="Draw")],
    timestamps=[1000])

# 77 drawing p4 scale
add("77_drawing_p4_scale", "Drawing scale p3 and p4", "typesetting",
    [style_line(size=48, align=5, outline=2, shadow=1)],
    [E(r"{\an7\pos(120,100)\p1\bord4}m 0 0 l 300 0 300 200 0 200{\p0}"),
     E(r"{\an7\pos(520,100)\c&H00FF80&\p2}m 0 0 l 400 0 400 300 0 300{\p0}"),
     E(r"{\an7\pos(120,420)\c&H80FFFF&\p3}m 0 0 l 1600 0 1600 800 0 800{\p0}"),
     E(r"{\an7\pos(700,420)\c&HFF80C0&\p4}m 0 0 l 3200 0 3200 1600 0 1600{\p0}")],
    timestamps=[1000])

# 78 drawing clip transform
add("78_drawing_clip_transform", "Drawings with clips and transforms", "typesetting",
    [style_line(size=48, align=5, outline=2, shadow=1)],
    [E(r"{\pos(320,240)\p1\frz20}m -120 -80 l 120 -80 120 80 -120 80{\p0}"),
     E(r"{\pos(900,240)\p1\fax0.3\fay-0.15\clip(700,120,1100,380)}m -120 -80 l 120 -80 120 80 -120 80{\p0}"),
     E(r"{\pos(640,520)\p1\fry25\frx-15}m -140 -70 l 140 -70 140 70 -140 70{\p0}")],
    timestamps=[1000])

# 79 karaoke colors
add("79_karaoke_colors", "Karaoke with colours and offsets", "typesetting",
    [style_line(size=48, pc="&H0000FFFF", sc="&H00FF8000", oc="&H00202020", outline=3, shadow=1, align=5)],
    [E(r"{\pos(640,180)}{\k60}One {\k80}two {\kf100}three {\kf120}four"),
     E(r"{\pos(640,360)}{\ko80}Outline {\ko80}karaoke {\ko80}reveal"),
     E(r"{\pos(640,540)\c&HFF0080&}{\kt120\kf100}Sweep {\kf100}clock {\kf160}offset")],
    timestamps=[600, 1300, 2200])

# 80 fade boundaries
add("80_fade_boundaries", "Fade in hold out boundaries", "typesetting",
    [style_line(size=50, outline=3, shadow=1, align=5)],
    [E(r"{\pos(640,220)\fad(1000,1000)}Fade boundary test"),
     E(r"{\pos(640,440)\fade(255,0,200,800,1600,2800,3600)}Complex boundary timing")],
    timestamps=[100, 500, 1100, 2400, 3500, 4200])

# 81 t timing bounds
add("81_t_timing_bounds", "Transform time bounds and clamping", "typesetting",
    [style_line(size=48, outline=3, shadow=1, align=5)],
    [E(r"{\pos(640,220)\t(1000,2000,\fscx180\c&H00FF00&)}Mid tween only"),
     E(r"{\pos(640,440)\t(200,4000,1.5,\frz30\bord8)}Accel tween bounds")],
    timestamps=[500, 900, 1500, 2500, 3900])

# 82 spacing scaled
add("82_spacing_scaled", "Letter spacing with scaling and wraps", "dialogue",
    [style_line(size=40, outline=2, shadow=1, align=5)],
    [E(r"{\pos(640,170)\fsp8\fscx110\fscy90}Wide spaced scaled"),
     E(r"{\pos(640,330)\fsp-2.5}Negative spacing text"),
     E(r"{\pos(640,490)\fsp4\fs60\fscx80\fscy120}Tall spaced big"),
     E(r"{\an2\fsp6}Spaced long line that wraps with margins and spacing applied to words")],
    timestamps=[1000])

# 83 faux bold italic
add("83_faux_bold_italic", "Synthetic bold and italic styles", "dialogue",
    [style_line("Default", "DejaVu Sans", 44, align=5, outline=2, shadow=1),
     style_line("CJK", "IPAGothic", 38, align=5, outline=2, shadow=1)],
    [E(r"{\pos(240,170)\b1}Bold"),
     E(r"{\pos(480,170)\b0}Regular"),
     E(r"{\pos(740,170)\i1}Italic"),
     E(r"{\pos(1010,170)\b1\i1}Bold Italic"),
     E(r"{\pos(260,350)\b700}Weight 700"),
     E(r"{\pos(560,350)\b400}Weight 400"),
     E(r"{\pos(880,350)\b900}Weight 900"),
     E(r"{\fnIPAGothic\pos(260,520)\b1}日本語太字"),
     E(r"{\fnIPAGothic\pos(680,520)\i1}日本語斜体"),
     E(r"{\fnIPAGothic\pos(1040,520)\b1\i1}太字斜体")],
    timestamps=[1000])

# 84 underline transform
add("84_underline_transform", "Underline and strike with transforms", "typesetting",
    [style_line(size=46, outline=1, shadow=1, align=5)],
    [E(r"{\pos(320,190)\u1\frz15}Underlined rotated"),
     E(r"{\pos(900,190)\s1\frz-12}Strikethrough rotated"),
     E(r"{\pos(320,410)\u1\s1\fax0.25\fscx120}Both sheared"),
     E(r"{\pos(900,410)\u1\i1\fscx80\fscy130}Italic underlined tall")],
    timestamps=[1000])

# 85 multistyle track
add("85_multistyle_track", "Many inline style transitions", "typesetting",
    [style_line(size=32, align=5, outline=2, shadow=1)],
    [E(r"{\pos(640,170)\b1}Bold {\i1}bolditalic {\b0\i0}{\fnDejaVu Sans}DejaVu {\fs44\c&H80FF80&}green big"),
     E(r"{\pos(640,350)}{\bord5\3c&HFF4040&}border {\fscx130\fsp3}wide {\frz10\fay0.1}tilted {\u1\s1}decorated"),
     E(r"{\pos(640,530)\fnIPAGothic\fs36}日本語 {\fnLiberation Sans\fs32\c&HFFC080&}Latin {\alpha&H60&}semi {\alpha&H00&}opaque")],
    timestamps=[1000])

# 86 multistyle wrap
add("86_multistyle_wrap", "Wrapped lines with style runs", "dialogue",
    [style_line(size=36, align=2, outline=2, shadow=1, ml=260, mr=260, mv=50)],
    [E(r"{\fnDejaVu Sans\fs40}Mixed font long line that should wrap automatically with style runs {\b1}bold segment continues across{\b0} wrap boundary and {\c&H00FF80&\fsp2}spaced green tail"),
     E(r"{\an8}A top aligned long line with {\fs52}bigger text inside{\fs36} then normal again and {\i1}italic words{\i0} to wrap across lines")],
    timestamps=[1000])

# 87 event margins
add("87_event_margins", "Event margin columns override styles", "dialogue",
    [style_line("Default", size=40, align=2, ml=100, mr=100, mv=60),
     style_line("Left", size=40, align=1, ml=120, mr=120, mv=80),
     style_line("Right", size=40, align=3, ml=120, mr=120, mv=80)],
    ["0,0:00:00.00,0:00:05.00,Default,,200,200,120,,Event margins override the style margins for centered wrapped dialogue text",
     "0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Style margins apply when event margins are zero and wrap this centered line",
     "0,0:00:00.00,0:00:05.00,Left,,60,240,140,,Left aligned event with custom left and right margins",
     "0,0:00:00.00,0:00:05.00,Right,,240,60,160,,Right aligned event with custom left and right margins"],
    timestamps=[1000])

# 88 frame 960x540
add("88_frame_960x540", "Frame scaling 960x540", "dialogue",
    [style_line(size=44, outline=2, shadow=1, align=2, ml=60, mr=60, mv=50)],
    [E(r"Dialogue text scaled into 960x540 frame"),
     E(r"{\an8\pos(640,120)}Positioned at PlayRes 640 120"),
     E(r"{\an5\pos(640,420)\fscx120\fscy80}Scaled and positioned")],
    width=960, height=540, timestamps=[1000])

# 89 layoutres blur
add("89_layoutres_blur", "LayoutRes blur and border scaling", "typesetting",
    [style_line(size=44, outline=4, shadow=2, align=5)],
    [E(r"{\pos(340,200)\blur2}Blur two layoutres"),
     E(r"{\pos(900,200)\be2}Borders two layoutres"),
     E(r"{\pos(640,430)\bord5\shad3}Border shadow scaled"),
     E(r"{\pos(640,590)\blur4\be1}Blur four edge one")],
    timestamps=[1000],
    extra_info="LayoutResX: 640\nLayoutResY: 360")

# 90 shadow negative alpha
add("90_shadow_neg_alpha", "Negative shadows and alpha channels", "typesetting",
    [style_line(size=48, outline=3, shadow=2, align=5)],
    [E(r"{\pos(320,200)\xshad-10\yshad-6\4c&H004080FF&\4a&H40&}Negative shadow"),
     E(r"{\pos(900,200)\xshad14\yshad10\shad4\4c&H0000FF00&}Positive big shadow"),
     E(r"{\pos(640,430)\bord0\shad8\4a&HA0&}No border alpha shadow"),
     E(r"{\pos(640,580)\bord10\shad0\3a&H80&}Semi transparent border")],
    timestamps=[1000])

# 91 zero outline
add("91_zero_outline", "Zero border and shadow colours", "typesetting",
    [style_line(size=54, outline=0, shadow=0, align=5)],
    [E(r"{\pos(640,190)\bord0\shad0}Zero border shadow"),
     E(r"{\pos(640,340)\1a&H60&\c&H40FF80&}Alpha primary colour"),
     E(r"{\pos(640,500)\3c&H000000&\3a&HFF&}Outline alpha opaque"),
     E(r"{\pos(640,620)\4c&HFFFFFF&\4a&H20&\shad0\bord0}Shadow colour ignored")],
    timestamps=[1000])

# 92 bidi brackets hebrew
add("92_bidi_brackets_hebrew", "Hebrew Arabic mixed BiDi punctuation", "typesetting",
    [style_line("Default", "DejaVu Sans", 42, outline=2, shadow=1, align=5)],
    [E(r"{\pos(640,150)}שלום עולם 123 مرحبا"),
     E(r"{\pos(640,290)}[שלום] (עולם) {123} עברית"),
     E(r"{\pos(640,430)}abc שלום def مرحبا ghi"),
     E(r"{\pos(640,570)}עברית: 2024, מחיר 12.5!")],
    timestamps=[1000])

# 93 bidi wrap rtl
add("93_bidi_wrap_rtl", "BiDi wrapping Hebrew and Arabic", "dialogue",
    [style_line("Default", "DejaVu Sans", 38, outline=2, shadow=1, align=2, ml=300, mr=300, mv=50)],
    [E("שלום עולם זהו טקסט ארוך בעברית שצריך לעבור שורה אוטומטית במצב גלישה רגיל"),
     E(r"{\an8}مرحبا بالعالم هذا نص عربي طويل يجب أن يلتف تلقائيا إلى عدة أسطر"),
     E(r"{\an1}Mixed English and שלום עולם text wrapping across lines with 123 numbers")],
    timestamps=[1000],
    extra_info="WrapStyle: 0")

# 94 clip tween
add("94_clip_tween", "Animated rect clip tween", "typesetting",
    [style_line(size=52, outline=3, shadow=1, align=5)],
    [E(r"{\pos(640,220)\clip(320,120,960,260)\t(0,2500,\clip(480,120,800,320))}Rect clip tween"),
     E(r"{\pos(640,460)\iclip(400,390,900,520)\t(500,3000,\iclip(520,390,760,540))}Inverse clip tween")],
    timestamps=[600, 1500, 2900])

# 95 clip vector scale
add("95_clip_vector_scale", "Vector clip scale argument", "typesetting",
    [style_line(size=54, outline=3, shadow=0, align=5)],
    [E(r"{\pos(640,220)\clip(2,m 640 240 l 1920 240 1920 640 640 640 c)}Vector clip scale two"),
     E(r"{\pos(640,460)\iclip(3,m 1000 900 l 3000 900 3000 2400 1000 2400 c)}Vector inverse scale three")],
    timestamps=[1000])

# 96 reset style runs
add("96_reset_style_runs", "Reset named style and inline after reset", "typesetting",
    [style_line("Default", "Liberation Sans", 42, outline=2, shadow=1, align=5),
     style_line("Fancy", "DejaVu Sans", 46, pc="&H0080FF80", sc="&H0000FFFF", oc="&H004020A0",
                bc="&H80000000", bold=1, italic=1, outline=5, shadow=2, align=5)],
    [E(r"{\pos(640,160)\b1\i1\c&H00FFFF&\frz10}Fancy overrides{\rFancy} reset named Fancy{\r} reset default"),
     E(r"{\pos(640,330)\fs64\bord6\shad4}{\rFancy\fs32} reset then inline size"),
     E(r"{\pos(640,500)\fnDejaVu Sans\c&HFF8080&}{\r}X resets default font")],
    timestamps=[1000])

# 97 fe and fn reset
add("97_fe_fn_reset", "Encoding tag and empty font reset", "dialogue",
    [style_line(size=40, align=5, outline=2, shadow=1)],
    [E(r"{\pos(640,180)\fe0}Encoding fe0 text"),
     E(r"{\pos(640,300)\fe128}Encoding fe128 text"),
     E(r"{\pos(640,420)\fn\b1}Empty fn resets default font"),
     E(r"{\pos(640,560)\fnDejaVu Sans\fs44}DejaVu changed{\fn} back to default")],
    timestamps=[1000])

# 98 border box scale
add("98_border_box_scale", "BorderStyle 3 box scaling and spacing", "typesetting",
    [style_line("Box", "Liberation Sans", 42, pc="&H000000FF", oc="&H002020C0", bc="&H60000000",
                borderstyle=3, outline=7, shadow=2, align=5, ml=80, mr=80)],
    [E(r"{\pos(360,180)\fscx130\fscy80\bord5}Scaled box text", style="Box"),
     E(r"{\pos(900,180)\fsp4\bord6\3c&H00FF80&}Spaced green box", style="Box"),
     E(r"{\pos(640,400)\bord4\shad4\4a&H50&}Two line box\Nwith alpha shadow", style="Box"),
     E(r"{\pos(640,570)\fad(500,500)\bord3}Fading boxed text", style="Box")],
    timestamps=[800, 1800],
    extra_info="WrapStyle: 0")

# 99 escapes unknown tags
add("99_escapes_unknown_tags", "Unknown tags and literal escapes", "dialogue",
    [style_line(size=44, align=5, outline=2, shadow=1)],
    [E(r"{\pos(640,180)\unknown123\b1}Bold with unknown tag"),
     E(r"{\pos(640,310)\xyz\c&H00FF80&}Green after unknown"),
     E(r"{\pos(640,440)}{not a tag}Plain text after braces"),
     E(r"{\pos(640,570)\b1\b0\fs48}Multiple {\i1}italic {\i0}normal")],
    timestamps=[1000])

# 100 heavy layered combo
add("100_heavy_layered_combo", "Heavy layered composition", "typesetting",
    [style_line("Sign", "Liberation Sans", 50, pc="&H00F0F8FF", sc="&H0000FFFF",
                oc="&H00301060", bc="&H80000000", bold=1, outline=4, shadow=2, align=5),
     style_line("Alt", "DejaVu Sans", 32, pc="&H00FFE0A0", outline=2, shadow=1, align=5)],
    [E(r"{\pos(640,360)\c&H402020&\bord0\shad0\blur3\p1}m -300 -90 l 300 -90 300 90 -300 90 c{\p0}", style="Sign"),
     E(r"{\pos(640,300)\org(640,300)\frz-5\blur1.2\fad(400,400)\t(0,3000,\c&H00FFE0&)}{\kf150}LAYERED {\kf150}HEAVY", style="Sign"),
     E(r"{\pos(640,390)\fs28\bord2\shad1\c&H00D0FF&\clip(240,320,1040,460)}Clipped subtitle engine combo", style="Sign"),
     E(r"{\pos(640,540)\fnDejaVu Sans\fs30\fsp2\fax0.1\blur0.5}Sheared blurred tail", style="Sign")],
    timestamps=[800, 1800, 3200])

# write fixture files
names = set()
for d in fixtures:
    names.add(d['name'])
    fname = d['name'] + '.ass'
    (FX / fname).write_text(d['text'], encoding='utf-8')

# update manifest: remove existing blocks whose name in names, append new
manifest = MANIFEST.read_text(encoding='utf-8')
blocks = re.split(r'\n(?=\[\[fixture\]\])', manifest.strip())
kept = []
for b in blocks:
    m = re.search(r'^name = "(.*)"$', b, re.M)
    if m and m.group(1) in names:
        continue
    kept.append(b)
out = '\n\n'.join(kept).strip() + '\n'
for d in fixtures:
    out += f'''\n[[fixture]]
name = "{d['name']}"
file = "{d['name']}.ass"
category = "{d['category']}"
width = {d['width']}
height = {d['height']}
timestamps_ms = {d['timestamps']}
'''
    if d['codepage']:
        out += f'codepage = "{d["codepage"]}"\n'
MANIFEST.write_text(out, encoding='utf-8')
print(f"generated {len(fixtures)} fixtures")
