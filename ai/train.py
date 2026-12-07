"""RF-DETR training driven by P1Viewer (crates/train). Contract: PLAN.md §9.2.

    train.py --probe                       print {"torch", "device"}; fetches pretrained weights (RF_HOME)
    train.py <dataset> <out> '<opts json>' train; opts: arch, epochs, batch, resolution, device, resume, pretrain

stdout carries only JSON lines: {"event": "log"|"epoch"|"done"|"failed", ...}; library noise goes to stderr.
Stop: a "stop" line on stdin, stdin EOF or SIGTERM -> checkpoint <out>/last.ckpt, then {"event":"failed","error":"cancelled"}.
"""
import json, os, signal, sys, threading, traceback
from pathlib import Path

EV = os.fdopen(os.dup(1), "w", buffering=1)  # events keep the real stdout...
os.dup2(2, 1)  # ...everything else (rich tables, print) goes to stderr
sys.stdout = sys.stderr
STOP = threading.Event()


def emit(event, **kw):
    EV.write(json.dumps({"event": event, **kw}) + "\n")


def device_name(want=None):
    import torch
    if want:
        return want
    return "cuda" if torch.cuda.is_available() else "mps" if torch.backends.mps.is_available() else "cpu"


# Apache-2.0 sizes only (code and weights, rfdetr 1.13.0 README); never Atto/Femto/Pico/XL/2XL (PML 1.0).
SIZES = {"rfdetr-n": "RFDETRNano", "rfdetr-s": "RFDETRSmall", "rfdetr-m": "RFDETRMedium", "rfdetr-l": "RFDETRLarge"}


def model_class(arch):
    import rfdetr
    return getattr(rfdetr, SIZES[arch])


def num(v):
    return None if v is None else round(float(v), 6)


def watch_stdin():
    for line in sys.stdin:
        if line.strip() == "stop":
            break
    STOP.set()  # "stop" or EOF (app gone)


def per_class(metrics, prefix, ids):
    """{category id: AP50:95} from '<prefix>AP/<name>' keys."""
    return {ids[k[len(prefix) + 3:]]: num(v) for k, v in metrics.items() if k.startswith(prefix + "AP/") and k[len(prefix) + 3:] in ids}


def train(dataset, out, opts):
    import pytorch_lightning as pl
    import rfdetr.training as rt

    out.mkdir(parents=True, exist_ok=True)
    cats = json.loads((dataset / "valid" / "_annotations.coco.json").read_text())["categories"]
    ids = {c["name"]: str(c["id"]) for c in cats if c["id"] != 0}
    epochs, best = opts["epochs"], {}

    class Events(pl.Callback):
        def on_train_batch_end(self, trainer, *_):
            if STOP.is_set() and not trainer.should_stop:
                trainer.save_checkpoint(str(out / "last.ckpt"))
                trainer.should_stop = True

        def on_train_epoch_end(self, trainer, _module):
            if STOP.is_set():
                return
            m = {k: float(v) for k, v in trainer.callback_metrics.items() if v.numel() == 1}
            loss = m.get("train/loss", m.get("loss"))
            ev = dict(epoch=trainer.current_epoch + 1, epochs=epochs, loss=num(loss), map50=num(m.get("val/mAP_50")), map50_95=num(m.get("val/mAP_50_95")))
            emit("epoch", **ev)
            if ev["map50_95"] is not None and ev["map50_95"] >= best.get("map50_95", -1):
                best.update(map50=ev["map50"], map50_95=ev["map50_95"], per_class=per_class(m, "val/", ids), epoch=ev["epoch"])

    cb = Events()
    build = rt.build_trainer
    rt.build_trainer = lambda *a, **k: build(*a, extra_callbacks=[cb], **k)  # Model.train() takes no callbacks

    dev, res = device_name(opts.get("device")), opts["resolution"]
    batch = opts["batch"]
    emit("log", msg=f"device {dev}, resolution {res}, batch {batch}, epochs {epochs}")
    resume, pretrain = opts.get("resume"), opts.get("pretrain")
    if pretrain:  # a class list different from the dataset's gets a new head (rfdetr aligns num_classes)
        model = model_class(opts["arch"])(pretrain_weights=pretrain)
    else:
        emit("log", msg=f"loading {SIZES[opts['arch']]} COCO weights (downloaded once, on first use of this size)")
        model = model_class(opts["arch"])()
    model.train(dataset_dir=str(dataset), output_dir=str(out), epochs=epochs, batch_size=batch,
                grad_accum_steps=max(1, 16 // batch), resolution=res, device=dev,
                multi_scale=False,  # ponytail: fixed-GSD tiles; multi-scale at 1120 needs 2-4x memory (32 GB on MPS)
                resume=resume, tensorboard=False, progress_bar=None, log_per_class_metrics=True, run_test=False)
    if STOP.is_set():
        emit("failed", error="cancelled")
        return
    (out / "last.ckpt").unlink(missing_ok=True)  # finished: a later start() trains anew

    emit("log", msg="evaluating best weights on the test split")
    ckpt = out / "checkpoint_best_total.pth"
    final = model_class(opts["arch"])(pretrain_weights=str(ckpt), resolution=res)
    test = {}
    try:
        t = final.evaluate(split="test", dataset_dir=str(dataset), batch_size=batch, device=dev, progress_bar=None, log_per_class_metrics=True)
        test = {"map50": num(t.get("test/mAP_50")), "map50_95": num(t.get("test/mAP_50_95")), "per_class": per_class(t, "test/", ids)}
    except Exception as e:  # empty/missing test split must not lose the model
        emit("log", msg=f"test evaluation skipped: {e}")

    emit("log", msg="exporting ONNX")
    # Static batch 4: fastest on CoreML (crates/detect pads the last batch).
    onnx = Path(final.export(output_dir=str(out / "export"), batch_size=4, verbose=False))
    onnx = onnx.replace(out / "model.onnx")
    metrics = {"map50": best.get("map50"), "map50_95": best.get("map50_95"), "per_class": best.get("per_class", {}),
               "best_epoch": best.get("epoch"), "test": test}
    (out / "metrics.json").write_text(json.dumps(metrics, indent=1))
    emit("done", onnx=str(onnx), metrics=metrics, resolution=res, arch=opts["arch"])


def main():
    signal.signal(signal.SIGTERM, lambda *_: STOP.set())
    try:
        if sys.argv[1:] == ["--probe"]:
            import torch
            model_class("rfdetr-m")()  # downloads pretrained weights into RF_HOME
            emit("done", torch=torch.__version__, device=device_name())
            return
        dataset, out, opts = Path(sys.argv[1]), Path(sys.argv[2]), json.loads(sys.argv[3])
        threading.Thread(target=watch_stdin, daemon=True).start()
        train(dataset, out, opts)
    except BaseException as e:
        traceback.print_exc()
        emit("failed", error="cancelled" if STOP.is_set() else f"{type(e).__name__}: {e}")
        sys.exit(1)


if __name__ == "__main__":
    main()
