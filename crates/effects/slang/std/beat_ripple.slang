//! name Beat ripple
//! description A ring spreads out from a point on every beat. Each ring can have its own place, colour, thickness, speed and fade, picked at random or fixed, and can slow down or speed up as it travels.
//! audio
//! param random_origin bool true "Every ring starts somewhere different on the canvas; off, they all start at the centre point"
//! param center point 0 0 "Where the rings start when the origin is not random: drag its marker on the canvas"
//! when center random_origin off
//! param color_mode choice 0 Random|Palette|Static "Random: a new colour each ring. Palette: one of the colours below. Static: always the one colour"
//! param color color 1 0.2 0.6 "The colour of every ring"
//! when color color_mode Static
//! param palette_size int 4 1 8 "How many of the palette colours are used"
//! when palette_size color_mode Palette
//! param palette_1 color 1 0.15 0.35
//! when palette_1 color_mode Palette
//! param palette_2 color 1 0.6 0.1
//! when palette_2 color_mode Palette
//! param palette_3 color 0.95 0.9 0.2
//! when palette_3 color_mode Palette
//! param palette_4 color 0.2 0.9 0.4
//! when palette_4 color_mode Palette
//! param palette_5 color 0.15 0.7 1
//! when palette_5 color_mode Palette
//! param palette_6 color 0.5 0.3 1
//! when palette_6 color_mode Palette
//! param palette_7 color 1 0.3 0.9
//! when palette_7 color_mode Palette
//! param palette_8 color 1 1 1
//! when palette_8 color_mode Palette
//! param thickness_mode choice 0 Random_range|Constant "How thick the ring is (a fraction of the larger canvas side)"
//! param thickness_min float 0.04 0.005 0.8 "Thinnest ring"
//! when thickness_min thickness_mode Random_range
//! param thickness_max float 0.2 0.005 0.8 "Thickest ring"
//! when thickness_max thickness_mode Random_range
//! param thickness float 0.1 0.005 0.8 "Thickness of every ring"
//! when thickness thickness_mode Constant
//! param decay_mode choice 0 Random_range|Constant "How fast a ring fades"
//! param decay_min float 0.6 0.05 12 "Slowest fade, per second"
//! when decay_min decay_mode Random_range
//! param decay_max float 2.5 0.05 12 "Fastest fade, per second"
//! when decay_max decay_mode Random_range
//! param decay float 1.2 0.05 12 "Fade of every ring, per second"
//! when decay decay_mode Constant
//! param speed_mode choice 0 Random_range|Constant "How fast a ring spreads (fractions of the larger canvas side per second)"
//! param speed_min float 0.3 0.02 4 "Slowest ring"
//! when speed_min speed_mode Random_range
//! param speed_max float 1.0 0.02 4 "Fastest ring"
//! when speed_max speed_mode Random_range
//! param speed float 0.6 0.02 4 "Speed of every ring"
//! when speed speed_mode Constant
//! param resistance_mode choice 2 True|False|Off "True: a ring slows as it travels, like a ripple in thick water. False: it speeds up. Off: it keeps its speed"
//! param resistance float 1.2 0.05 6 "How strongly the speed changes with time, per second"
//! when resistance resistance_mode True
//! param resistance_push float 1.2 0.05 6 "How strongly the speed changes with time, per second"
//! when resistance_push resistance_mode False

float rnd(int id, int k) { return hashCell(id, k, 4177); }

// A value from the lower and upper end of a range, or the constant, by how the parameter is set.
float pick(int mode, float lo, float hi, float constantValue, float r)
{
    return mode == 0 ? lerp(min(lo, hi), max(lo, hi), r) : constantValue;
}

float3 paletteColor(int i)
{
    if (i == 0) return p_palette_1();
    if (i == 1) return p_palette_2();
    if (i == 2) return p_palette_3();
    if (i == 3) return p_palette_4();
    if (i == 4) return p_palette_5();
    if (i == 5) return p_palette_6();
    if (i == 6) return p_palette_7();
    return p_palette_8();
}

float4 effect(Sample s)
{
    float2 size = viewSize();
    float scale = max(max(size.x, size.y), 1e-4);
    int count = int(beatCount());
    float3 sum = float3(0.0, 0.0, 0.0);
    // every recent beat is a ring; its look comes from hashing the beat's own number, so it is the same on every frame and on every computer
    for (int i = 0; i < 8; i++)
    {
        float power = beatPower(i);
        float age = time() - beatTime(i);
        if (power <= 0.0 || age < 0.0)
            continue;
        int id = count - i;
        float thick = pick(p_thickness_mode(), p_thickness_min(), p_thickness_max(), p_thickness(), rnd(id, 3));
        float decay = pick(p_decay_mode(), p_decay_min(), p_decay_max(), p_decay(), rnd(id, 4));
        float fade = exp(-decay * age) * power;
        if (fade < 0.004)
            continue;
        float speed = pick(p_speed_mode(), p_speed_min(), p_speed_max(), p_speed(), rnd(id, 5));
        float reached = speed * age;
        int rmode = p_resistance_mode();
        if (rmode == 0)
        {
            float k = max(p_resistance(), 1e-3);
            reached = speed * (1.0 - exp(-k * age)) / k;
        }
        else if (rmode == 1)
        {
            float k = max(p_resistance_push(), 1e-3);
            reached = speed * (exp(min(k * age, 5.0)) - 1.0) / k;
        }
        float2 origin = p_center();
        if (p_random_origin())
            origin = viewMin() + float2(rnd(id, 1), rnd(id, 2)) * size;
        float3 tint = p_color();
        int cmode = p_color_mode();
        if (cmode == 0)
            tint = hsv(rnd(id, 6), 0.85, 1.0);
        else if (cmode == 1)
            tint = paletteColor(min(int(floor(rnd(id, 6) * float(p_palette_size()))), p_palette_size() - 1));
        float d = length(s.pos - origin) / scale;
        sum += tint * (pulse(d, reached, thick) * fade);
    }
    return float4(saturate(sum), 1.0);
}
