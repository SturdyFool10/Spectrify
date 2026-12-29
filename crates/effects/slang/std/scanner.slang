//! name Scanner
//! description A bright head sweeping back and forth (Knight Rider).
//! param color color 1 0 0
//! param background color 0 0 0
//! param speed float 0.5 0.05 4 "Sweeps per second"
//! param width float 0.12 0.01 1 "Head size (fraction of the canvas)"
//! param angle float 0 0 360
float4 effect(Sample s)
{
    float p = frac(time() * p_speed() * 0.5) * 2.0;
    float head = p < 1.0 ? p : 2.0 - p;
    float v = pulse(along(s, p_angle()), head, p_width());
    return float4(lerp(p_background(), p_color(), v * v), 1.0);
}
