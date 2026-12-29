//! name Theater chase
//! description Lights marching along a direction in even groups, the way old cinema marquees do.
//! param color color 1 0.7 0.2
//! param background color 0.02 0 0
//! param spacing float 4 1 30 "Canvas units between lit groups"
//! param duty float 0.33 0.05 0.95 "Fraction of each group that is lit"
//! param speed float 3 -20 20 "Units per second"
//! param angle float 0 0 360
float4 effect(Sample s)
{
    float a = radians(p_angle());
    float x = dot(s.pos, float2(cos(a), sin(a))) - time() * p_speed();
    FP_PRECISE float f = x / p_spacing() - floor(x / p_spacing());
    float on = f < p_duty() ? 1.0 : 0.0;
    return float4(lerp(p_background(), p_color(), on), 1.0);
}
