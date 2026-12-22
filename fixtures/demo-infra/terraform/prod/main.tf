# PROD. Перед apply: terraform plan -out=tfplan и показать план Ивану. Мелочей в terraform не бывает.
terraform {
  backend "s3" {
    bucket = "acme-terraform-state"
    key    = "prod/terraform.tfstate"
    region = "eu-central-1"
  }
}

module "cluster" {
  source       = "../modules/cluster"
  name         = "prod-eu-1"
  node_count   = 12
  disk_type    = "ssd"   # etcd на сетевых дисках не живёт
}

module "backups" {
  source = "../modules/s3-bucket"
  name   = "acme-backups"
}
