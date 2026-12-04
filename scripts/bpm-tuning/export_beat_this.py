import torch,numpy as np,torchaudio,sys
from beat_this.inference import load_model
from beat_this.preprocessing import LogMelSpect
m=load_model('small0','cpu')
class W(torch.nn.Module):
    def __init__(s,m): super().__init__(); s.m=m
    def forward(s,x):
        o=s.m(x); return o['beat'],o['downbeat']
w=W(m).eval()
x=torch.randn(1,1500,128)
torch.onnx.export(w,(x,),'onnx/beat_this_small0.onnx',input_names=['spect'],output_names=['beat','downbeat'],opset_version=17,dynamo=False)
fb=LogMelSpect().spect_class.mel_scale.fb.numpy().astype('<f4')  # [513,128]
print(fb.shape); fb.tofile('onnx/mel_513x128.f32')
import onnxruntime as ort
s=ort.InferenceSession('onnx/beat_this_small0.onnx',providers=['CPUExecutionProvider'])
with torch.no_grad(): ref=w(x)
out=s.run(None,{'spect':x.numpy()})
print('max diff',max(abs(out[0]-ref[0].numpy()).max(),abs(out[1]-ref[1].numpy()).max()))
