//! name Stripes
//! description Sharp stripes or a checkerboard of two colours, optionally scrolling.
//! param color1 color 1 1 1
//! param color2 color 0 0 0.15
//! param size float 3 0.2 40 "Canvas units per stripe"
//! param angle float 45 0 360
//! param speed float 0 -20 20 "Units per second"
//! param checker bool false "A checkerboard instead of stripes"
float4 effect(Sample s)
{
    float a = radians(p_angle());
    float2 d = float2(cos(a), sin(a));
    float x = dot(s.pos, d) - time() * p_speed();
    float y = dot(s.pos, float2(-d.y, d.x));
    int ix = int(floor(x / p_size()));
    int iy = int(floor(y / p_size()));
    int k = p_checker() ? (ix + iy) : ix;
    float on = (k & 1) == 0 ? 1.0 : 0.0;
    return float4(lerp(p_color2(), p_color1(), on), 1.0);
}
