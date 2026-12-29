//! name Wave
//! description A travelling wave blending two colours.
//! param low color 0 0 0.3
//! param high color 0 0.8 1
//! param wavelength float 0.5 0.05 4 "Canvas widths per wave"
//! param speed float 0.3 -3 3 "Waves per second"
//! param angle float 0 0 360
//! param sharpness float 1 0.3 6 "Higher = narrower crests"
float4 effect(Sample s)
{
    float v = 0.5 + 0.5 * sin(TAU * (along(s, p_angle()) / p_wavelength() - time() * p_speed()));
    return float4(lerp(p_low(), p_high(), pow(v, p_sharpness())), 1.0);
}
