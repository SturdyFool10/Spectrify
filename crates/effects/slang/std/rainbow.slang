//! name Rainbow
//! description Hue sweeping across the canvas and drifting over time.
//! param speed float 0.1 -2 2 "Hue cycles per second"
//! param scale float 1.0 0.1 8 "Hue cycles across the canvas"
//! param angle float 0 0 360 "Direction of travel in degrees (0 = left to right, 90 = upwards)"
//! param saturation float 1 0 1
//! param brightness float 1 0 1
float4 effect(Sample s)
{
    float h = along(s, p_angle()) * p_scale() - time() * p_speed();
    return float4(hsv(h, p_saturation(), p_brightness()), 1.0);
}
