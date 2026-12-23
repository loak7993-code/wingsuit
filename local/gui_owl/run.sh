#!/bin/bash
# The whole run on a rented GPU box. Logs to /workspace/run.log next to it.
set -u
cd /workspace
export HF_HOME=/workspace/hf PIP_NO_CACHE_DIR=1 TOKENIZERS_PARALLELISM=false
python -m pip install -q --upgrade pip
python -m pip install -q --upgrade "transformers>=4.57" "peft>=0.17" "accelerate>=1.9" "datasets>=3.6" pillow hf_transfer
python -c "import torch; print('torch', torch.__version__, 'cuda', torch.version.cuda, torch.cuda.get_device_name(0))"
python train.py --out /workspace/wingsuit-gui-owl-4b --dtype "${DTYPE:-bf16}" --train-hours "${TRAIN_HOURS:-2.5}" --batch "${BATCH:-4}" --accum "${ACCUM:-4}"
echo "exit $?" >> /workspace/run.log
touch /workspace/DONE