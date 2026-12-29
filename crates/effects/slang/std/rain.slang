//! name Rain
//! description Streaks falling down the canvas, each column at its own pace; a green setting gives the film "digital rain".
//! param color color 0.5 0.8 1
//! param background color 0 0.01 0.04
//! param density float 0.55 0.05 1 "How many columns have a streak"
//! param speed float 0.6 0.05 4 "Falls per second"
//! param length float 0.35 0.05 1.5 "Streak length (fraction of the canvas)"
//! param columns float 0.6 0.1 4 "Streaks per canvas unit across"
//! param angle float 90 0 360 "Direction of fall (90 = down... travel is towards 270)"
float4 effect(Sample s)
{
    float a = radians(p_angle());
    float2 dir = float2(cos(a), sin(a));
    float across = dot(s.pos, float2(-dir.y, dir.x)) * p_columns();
    int col = int(floor(across));
    float seed = hashCell(col, 0, 3);
    float live = seed < p_density() ? 1.0 : 0.0;
    float pace = p_speed() * (0.6 + 0.8 * hashCell(col, 0, 4));
    float h = dot(s.uv - 0.5, dir) + 0.5;
    FP_PRECISE float head = frac(time() * pace + hashCell(col, 0, 5));
    // distance behind the head, falling in the direction opposite to `dir`
    FP_PRECISE float behind = (1.0 - h) - head;
    behind = behind - floor(behind);
    float streak = saturate(1.0 - behind / p_length());
    float v = live * streak * streak;
    return float4(lerp(p_background(), p_color(), v), 1.0);
}
