//! Diagnostic: load the ONNX model and embed a couple of frames.
//!
//! Confirms the model input name, the output shape and that quantization produces
//! sane cosine values, without running the whole pipeline.

use cs_core::types::Rgb224;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(model_arg) = args.first() else {
        eprintln!("usage: modelprobe MODEL.onnx [ONNXRUNTIME_LIBRARY]");
        std::process::exit(2);
    };
    let model = PathBuf::from(model_arg);
    let runtime = args.get(1).map(PathBuf::from);
    println!("model   : {}", model.display());
    println!("runtime : {runtime:?}");

    let mut embedder = cs_ai::Embedder::load(&model, runtime.as_deref(), 4, 4)?;
    println!("loaded ok");

    // Two different frames and one repeat of the first.
    let a = frame(|x, y| ((x * 3 + y) % 256) as u8);
    let b = frame(|x, y| ((x + y * 7) % 256) as u8);
    let refs = vec![&a, &b, &a];
    let out = embedder.embed_batch(&refs)?;
    println!("embedded {} frames", out.len());
    println!("self cosine    : {:.4}", cs_ai::cosine(&out[0], &out[2]));
    println!("cross cosine   : {:.4}", cs_ai::cosine(&out[0], &out[1]));
    println!("signature bound: {}", cs_ai::signature_bound(0.89));
    Ok(())
}

fn frame(f: impl Fn(usize, usize) -> u8) -> Rgb224 {
    let mut buf = Box::new([0u8; Rgb224::LEN]);
    for y in 0..224 {
        for x in 0..224 {
            let v = f(x, y);
            let i = (y * 224 + x) * 3;
            buf[i] = v;
            buf[i + 1] = v.wrapping_add(40);
            buf[i + 2] = v.wrapping_add(90);
        }
    }
    Rgb224(buf)
}
