//! name Palette flow
//! description Smooth bands of colour from a cosine palette (Inigo Quilez's), flowing along a direction. Change the four colours for a new look.
//! param a color 0.5 0.5 0.5 "Palette brightness offset"
//! param b color 0.5 0.5 0.5 "Palette contrast"
//! param c color 1 1 1 "Palette frequency"
//! param d color 0 0.33 0.67 "Palette phase"
//! param speed float 0.1 -2 2
//! param scale float 1 0.1 10
//! param angle float 0 0 360
float4 effect(Sample s)
{
    float t = along(s, p_angle()) * p_scale() - time() * p_speed();
    return float4(saturate(palette(t, p_a(), p_b(), p_c(), p_d())), 1.0);
}
