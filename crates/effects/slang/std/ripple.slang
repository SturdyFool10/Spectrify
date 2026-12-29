//! name Ripple
//! description Rings spreading out from a point, measured in canvas units so they stay round.
//! param color color 0.2 0.7 1
//! param background color 0 0 0.05
//! param center point 0 0 "Where it is centred, in canvas units: drag its marker on the canvas"
//! param wavelength float 0.25 0.03 2 "Ring spacing (fraction of the larger canvas side)"
//! param speed float 0.4 -3 3
//! param falloff float 1.0 0 6 "How fast rings fade with distance"
float4 effect(Sample s)
{
    float2 size = viewSize();
    float d = length(s.pos - p_center()) / max(max(size.x, size.y), 1e-4);
    float v = 0.5 + 0.5 * sin(TAU * (d / p_wavelength() - time() * p_speed()));
    float fade = exp(-d * p_falloff());
    return float4(lerp(p_background(), p_color(), v * v * fade), 1.0);
}
