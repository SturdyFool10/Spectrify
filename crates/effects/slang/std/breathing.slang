//! name Breathing
//! description A colour fading smoothly in and out; `spread` makes it roll across the canvas.
//! param color color 0 0.8 1
//! param period float 4 0.5 30 "Seconds per breath"
//! param depth float 1 0 1 "How far it dims"
//! param spread float 0 -2 2 "Phase offset across the canvas"
//! param angle float 0 0 360
float4 effect(Sample s)
{
    float phase = time() / p_period() - along(s, p_angle()) * p_spread();
    float k = 0.5 - 0.5 * cos(TAU * phase);
    return float4(p_color() * (1.0 - p_depth() + p_depth() * k * k), 1.0);
}
